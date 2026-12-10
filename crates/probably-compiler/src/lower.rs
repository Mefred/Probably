//! AST -> strict IR lowering, including semantic repair and function synthesis.

use crate::options::Budget;
use crate::sig::{collect_signatures, infer_signatures, type_from_expr, Signature};
use probably_ir::{
    Block, BlockId, Const, FuncId, Function, Instr, LocalDecl, LocalId, Module, Provenance,
    Terminator, Type, Value,
};
use probably_syntax::{Expr, FunctionDecl, Item, Program, Repair, RepairKind, Span, Stmt, Warning};
use std::collections::{BTreeMap, VecDeque};

pub struct LowerOutput {
    pub module: Module,
    pub repairs: Vec<Repair>,
    pub warnings: Vec<Warning>,
    pub synthesized_functions: usize,
}

pub fn lower_program(
    program: &mut Program,
    level: u8,
    budget: &mut Budget,
    file: Option<String>,
) -> LowerOutput {
    let mut repairs = Vec::new();
    let mut warnings = Vec::new();
    let mut sigs = collect_signatures(program, &mut repairs, level);
    infer_signatures(
        program,
        &mut sigs,
        level,
        budget,
        &mut repairs,
        &mut warnings,
    );

    let mut index: BTreeMap<String, usize> = BTreeMap::new();
    for (i, s) in sigs.iter().enumerate() {
        index.entry(s.name.clone()).or_insert(i);
        let _ = s;
    }
    let functions: Vec<Option<Function>> = (0..sigs.len()).map(|_| None).collect();
    for (i, s) in sigs.iter_mut().enumerate() {
        s.id = Some(FuncId(i as u32));
    }

    let default_file = file.clone();
    let mut lowerer = Lowerer {
        sigs,
        index,
        functions,
        pending: VecDeque::new(),
        repairs,
        warnings,
        level,
        default_file: default_file.clone(),
        synthesized_count: 0,
        entry: None,
        pending_ast: Vec::new(),
        synthesized_ast: Vec::new(),
    };

    let declarations: Vec<FunctionDecl> = program.functions().cloned().collect();
    for decl in &declarations {
        lowerer.lower_decl(decl);
    }
    lowerer.drain_pending();
    lowerer.synthesize_entry(program);
    lowerer.drain_pending();

    // Make synthesized functions visible to source reconstruction.
    for decl in lowerer.pending_ast.drain(..) {
        program.items.push(Item::Function(decl));
    }
    for decl in lowerer.synthesized_ast.drain(..) {
        program.items.push(Item::Function(decl));
    }

    let entry = lowerer.entry.unwrap_or(FuncId(0));
    let mut funcs = Vec::with_capacity(lowerer.functions.len());
    for (i, f) in lowerer.functions.into_iter().enumerate() {
        match f {
            Some(f) => funcs.push(f),
            None => {
                // Defensive: an unfilled slot becomes a trivial unit function so
                // that the universal compilation guarantee is preserved.
                let name = format!("__probably_unfilled_{i}");
                lowerer.warnings.push(Warning::new(
                    format!("internal: function slot {i} was not lowered; inserted a stub"),
                    Span::empty(0),
                ));
                funcs.push(stub_function(&name, &default_file));
            }
        }
    }
    let module = Module {
        functions: funcs,
        entry,
        provenance: default_file,
    };
    LowerOutput {
        module,
        repairs: lowerer.repairs,
        warnings: lowerer.warnings,
        synthesized_functions: lowerer.synthesized_count,
    }
}

fn stub_function(name: &str, file: &Option<String>) -> Function {
    Function {
        name: name.to_string(),
        params: Vec::new(),
        ret: Type::Unit,
        locals: Vec::new(),
        blocks: vec![Block {
            instrs: Vec::new(),
            term: Terminator::Return(None),
        }],
        entry: BlockId(0),
        provenance: file.clone().map(Provenance::file),
        synthesized: true,
    }
}

pub(crate) struct Lowerer {
    pub(crate) sigs: Vec<Signature>,
    pub(crate) index: BTreeMap<String, usize>,
    pub(crate) functions: Vec<Option<Function>>,
    pub(crate) pending: VecDeque<FunctionDecl>,
    pub(crate) pending_ast: Vec<FunctionDecl>,
    pub(crate) synthesized_ast: Vec<FunctionDecl>,
    pub(crate) repairs: Vec<Repair>,
    pub(crate) warnings: Vec<Warning>,
    pub(crate) level: u8,
    pub(crate) default_file: Option<String>,
    pub(crate) synthesized_count: usize,
    pub(crate) entry: Option<FuncId>,
}

pub(crate) struct FuncBuilder {
    pub(crate) func: Function,
    pub(crate) current: Option<BlockId>,
    pub(crate) scopes: Vec<BTreeMap<String, VarInfo>>,
    pub(crate) temp_counter: usize,
    pub(crate) loop_stack: Vec<LoopLabels>,
    pub(crate) unreachable_reported: bool,
}

#[derive(Clone)]
pub(crate) struct VarInfo {
    pub(crate) local: LocalId,
    pub(crate) ty: Type,
    pub(crate) mutable: bool,
}

#[derive(Clone, Copy)]
pub(crate) struct LoopLabels {
    pub(crate) break_block: BlockId,
    pub(crate) continue_block: BlockId,
}

impl Lowerer {
    pub(crate) fn sig_index(&self, name: &str) -> Option<usize> {
        self.index.get(name).copied()
    }

    pub(crate) fn type_env(&self, fb: &FuncBuilder) -> BTreeMap<String, Type> {
        let mut env = BTreeMap::new();
        for scope in &fb.scopes {
            for (name, info) in scope {
                env.insert(name.clone(), info.ty.clone());
            }
        }
        env
    }

    pub(crate) fn add_synthesized_signature(
        &mut self,
        decl: &FunctionDecl,
        param_types: Vec<Type>,
        ret: Type,
    ) -> usize {
        let name = self.unique_function_name(&decl.name);
        let mut decl = decl.clone();
        decl.name = name.clone();
        let id = FuncId(self.sigs.len() as u32);
        let sig = Signature {
            name: name.clone(),
            params: param_types
                .into_iter()
                .map(|ty| crate::sig::SigParam {
                    name: String::new(),
                    ty: Some(ty),
                    span: Span::empty(0),
                })
                .collect(),
            ret: Some(ret),
            ret_explicit: true,
            span: decl.span,
            file: decl.file.clone().or_else(|| self.default_file.clone()),
            synthesized: true,
            id: Some(id),
        };
        self.sigs.push(sig);
        self.index.insert(name, self.sigs.len() - 1);
        self.functions.push(None);
        self.synthesized_count += 1;
        if !decl.synthesized {
            decl.synthesized = true;
        }
        self.pending.push_back(decl.clone());
        self.synthesized_ast.push(decl);
        id.index()
    }

    fn unique_function_name(&self, base: &str) -> String {
        let base = if base.is_empty() { "synthesized" } else { base };
        if !self.index.contains_key(base) {
            return base.to_string();
        }
        let mut n = 2usize;
        loop {
            let candidate = format!("{base}__synth{n}");
            if !self.index.contains_key(&candidate) {
                return candidate;
            }
            n += 1;
        }
    }

    pub(crate) fn drain_pending(&mut self) {
        let mut guard = 0usize;
        while let Some(decl) = self.pending.pop_front() {
            guard += 1;
            if guard > 4096 {
                self.warnings.push(Warning::new(
                    "function synthesis limit reached; remaining synthesized bodies omitted",
                    Span::empty(0),
                ));
                break;
            }
            self.lower_decl(&decl);
        }
    }

    fn lower_decl(&mut self, decl: &FunctionDecl) {
        let Some(si) = self.sig_index(&decl.name) else {
            return;
        };
        let sig = self.sigs[si].clone();
        let Some(id) = sig.id else { return };
        let param_types: Vec<Type> = sig
            .params
            .iter()
            .map(|p| p.ty.clone().unwrap_or(Type::Int))
            .collect();
        let ret = sig.ret.clone().unwrap_or(Type::Unit);
        let mut func = Function {
            name: sig.name.clone(),
            params: Vec::new(),
            ret: ret.clone(),
            locals: Vec::new(),
            blocks: vec![Block::default()],
            entry: BlockId(0),
            provenance: Some(
                sig.file
                    .clone()
                    .or_else(|| self.default_file.clone())
                    .map(Provenance::file)
                    .unwrap_or(Provenance {
                        file: None,
                        span: Some(decl.span),
                        note: None,
                    }),
            ),
            synthesized: sig.synthesized || decl.synthesized,
        };
        if let Some(p) = func.provenance.as_mut() {
            p.span = Some(decl.span);
        }
        let mut scopes: Vec<BTreeMap<String, VarInfo>> = vec![BTreeMap::new()];
        for (i, pty) in param_types.iter().enumerate() {
            let name = decl
                .params
                .get(i)
                .map(|p| p.name.clone())
                .unwrap_or_else(|| format!("arg{i}"));
            let span = decl.params.get(i).map(|p| p.span);
            let local = alloc_local(&mut func, name.clone(), pty.clone(), true, span);
            func.params.push(local);
            scopes[0].insert(
                name,
                VarInfo {
                    local,
                    ty: pty.clone(),
                    mutable: true,
                },
            );
        }
        let mut fb = FuncBuilder {
            func,
            current: Some(BlockId(0)),
            scopes,
            temp_counter: 0,
            loop_stack: Vec::new(),
            unreachable_reported: false,
        };

        self.lower_block_stmts(&mut fb, &decl.body);
        if fb.current.is_some() {
            if let Some(tail) = &decl.body.tail {
                let expected = ret.clone();
                let (value, ty) = self.lower_expr(&mut fb, tail, Some(&expected), tail.span());
                if ret == Type::Unit {
                    let _ = (value, ty);
                    self.terminate(&mut fb, Terminator::Return(None));
                } else {
                    let (value, _) = self.coerce(&mut fb, value, ty, &ret, tail.span());
                    self.terminate(&mut fb, Terminator::Return(Some(value)));
                }
            } else if ret == Type::Unit {
                self.terminate(&mut fb, Terminator::Return(None));
            } else {
                self.repairs.push(Repair::new(
                    RepairKind::InsertReturn,
                    2,
                    format!(
                        "function `{}` can fall through without returning `{}`; inserted a default value",
                        sig.name, ret
                    ),
                    decl.body.span,
                ));
                let (value, _) = self.default_value(&mut fb, &ret);
                self.terminate(&mut fb, Terminator::Return(Some(value)));
            }
        }
        if fb.current.is_some() {
            // Any block still open at this point is dangling; terminate it so
            // the verifier always sees well-formed control flow.
            let ret = fb.func.ret.clone();
            if ret == Type::Unit {
                self.terminate(&mut fb, Terminator::Return(None));
            } else {
                let (value, _) = self.default_value(&mut fb, &ret);
                self.terminate(&mut fb, Terminator::Return(Some(value)));
            }
        }
        self.initialize_locals(&mut fb);
        let current = fb.current;
        let func = fb.func;
        self.functions[id.index()] = Some(func);
        let _ = current;
    }

    /// Give every non-parameter local a deterministic entry value.  This makes
    /// definite-assignment succeed for every source shape, including reads of
    /// otherwise-undefined names and variables assigned on only one branch.
    fn initialize_locals(&mut self, fb: &mut FuncBuilder) {
        use std::collections::BTreeSet;
        let params: BTreeSet<usize> = fb.func.params.iter().map(|p| p.index()).collect();
        // An entry-block write before the first read dominates every later
        // reachable use. Keep defaults for locals without that guarantee.
        let mut first_access = vec![None; fb.func.locals.len()];
        for instr in &fb.func.blocks[0].instrs {
            for value in instr.values() {
                if let Value::Local(id) = value {
                    first_access[id.index()].get_or_insert(false);
                }
            }
            if let Some(dest) = instr.dest() {
                first_access[dest.index()].get_or_insert(true);
            }
        }
        let mut prologue = Vec::new();
        for (i, local) in fb.func.locals.iter().enumerate() {
            if params.contains(&i) || first_access[i] == Some(true) {
                continue;
            }
            let dest = LocalId(i as u32);
            match &local.ty {
                Type::Unit => prologue.push(Instr::Const {
                    dest,
                    value: Const::Unit,
                }),
                Type::Bool => prologue.push(Instr::Const {
                    dest,
                    value: Const::Bool(false),
                }),
                Type::Float | Type::F32 | Type::F64 => prologue.push(Instr::Const {
                    dest,
                    value: Const::Float(0.0),
                }),
                Type::Str => prologue.push(Instr::Const {
                    dest,
                    value: Const::Str(String::new()),
                }),
                Type::Array(inner) => {
                    if matches!(**inner, Type::Array(_)) {
                        prologue.push(Instr::Const {
                            dest,
                            value: Const::Int(0),
                        });
                    } else {
                        prologue.push(Instr::MakeArray {
                            dest,
                            elem_ty: (**inner).clone(),
                            elems: Vec::new(),
                        });
                    }
                }
                _ => prologue.push(Instr::Const {
                    dest,
                    value: Const::Int(0),
                }),
            }
        }
        let old = std::mem::take(&mut fb.func.blocks[0].instrs);
        fb.func.blocks[0].instrs = prologue;
        fb.func.blocks[0].instrs.extend(old);
    }

    fn synthesize_entry(&mut self, program: &mut Program) {
        let main_idx = self.sig_index("main");
        if let Some(mi) = main_idx {
            let sig = self.sigs[mi].clone();
            let needs_wrapper = !sig.params.is_empty() || sig.ret_type() != Type::Unit;
            if !needs_wrapper {
                self.entry = sig.id;
                return;
            }
            let mut args = Vec::new();
            for p in &sig.params {
                args.push(default_ast_expr(&p.ty.clone().unwrap_or(Type::Int)));
            }
            let call = Expr::call(Expr::ident("main", Span::empty(0)), args, Span::empty(0));
            let decl = FunctionDecl {
                name: "__probably_entry".to_string(),
                name_span: Span::empty(0),
                params: Vec::new(),
                ret: None,
                body: probably_syntax::Block {
                    stmts: vec![Stmt::Expr {
                        expr: call,
                        semicolon: false,
                    }],
                    tail: None,
                    span: Span::empty(0),
                },
                span: Span::empty(0),
                file: self.default_file.clone(),
                synthesized: true,
            };
            self.repairs.push(Repair::new(
                RepairKind::SynthesizeEntryPoint,
                2,
                "synthesized a zero-argument entry wrapper for `main`",
                sig.span,
            ));
            let idx = self.add_synthesized_signature(&decl, Vec::new(), Type::Unit);
            self.entry = Some(FuncId(idx as u32));
            return;
        }

        // No main: synthesize one that calls zero-argument unit functions, or
        // reports the shape of the program if there are none.
        let mut calls = Vec::new();
        let mut described = Vec::new();
        for sig in self.sigs.clone() {
            if sig.name == "main" || sig.params.iter().any(|p| p.ty.is_none()) {
                continue;
            }
            if sig.params.is_empty() && sig.ret_type() == Type::Unit && sig.id.is_some() {
                calls.push(Stmt::Expr {
                    expr: Expr::call(
                        Expr::ident(sig.name.clone(), Span::empty(0)),
                        Vec::new(),
                        Span::empty(0),
                    ),
                    semicolon: false,
                });
                described.push(sig.name.clone());
            }
        }
        if calls.is_empty() {
            let text = if self.sigs.is_empty() {
                "probably: empty program".to_string()
            } else {
                format!("probably: {} function(s), no entry point", self.sigs.len())
            };
            calls.push(Stmt::Expr {
                expr: Expr::call(
                    Expr::ident("print", Span::empty(0)),
                    vec![Expr::str(text, Span::empty(0))],
                    Span::empty(0),
                ),
                semicolon: false,
            });
            described.push("print".to_string());
        }
        let decl = FunctionDecl {
            name: "main".to_string(),
            name_span: Span::empty(0),
            params: Vec::new(),
            ret: None,
            body: probably_syntax::Block {
                stmts: calls,
                tail: None,
                span: Span::empty(0),
            },
            span: Span::empty(0),
            file: self.default_file.clone(),
            synthesized: true,
        };
        self.repairs.push(Repair::new(
            RepairKind::SynthesizeEntryPoint,
            3,
            format!("synthesized entry point calling {}", described.join(", ")),
            Span::empty(0),
        ));
        let idx = self.add_synthesized_signature(&decl, Vec::new(), Type::Unit);
        self.entry = Some(FuncId(idx as u32));
        let _ = program;
    }

    pub(crate) fn new_block(&mut self, fb: &mut FuncBuilder) -> BlockId {
        let id = BlockId(fb.func.blocks.len() as u32);
        fb.func.blocks.push(Block::default());
        id
    }

    pub(crate) fn switch(&self, fb: &mut FuncBuilder, block: BlockId) {
        fb.current = Some(block);
    }

    pub(crate) fn terminate(&mut self, fb: &mut FuncBuilder, term: Terminator) {
        if let Some(current) = fb.current.take() {
            fb.func.blocks[current.index()].term = term;
        }
    }

    pub(crate) fn emit(&mut self, fb: &mut FuncBuilder, instr: Instr) {
        if let Some(current) = fb.current {
            fb.func.blocks[current.index()].instrs.push(instr);
        }
    }

    pub(crate) fn emit_jump(&mut self, fb: &mut FuncBuilder, target: BlockId) {
        self.terminate(fb, Terminator::Jump(target));
    }

    pub(crate) fn alloc_local(
        &mut self,
        fb: &mut FuncBuilder,
        name: impl Into<String>,
        ty: Type,
        mutable: bool,
        span: Option<Span>,
    ) -> LocalId {
        alloc_local(&mut fb.func, name.into(), ty, mutable, span)
    }

    pub(crate) fn temp(&mut self, fb: &mut FuncBuilder, ty: Type) -> LocalId {
        let n = fb.temp_counter;
        fb.temp_counter += 1;
        self.alloc_local(fb, format!("$t{n}"), ty, true, None)
    }

    pub(crate) fn emit_const(&mut self, fb: &mut FuncBuilder, dest: LocalId, c: Const) {
        self.emit(fb, Instr::Const { dest, value: c });
    }

    pub(crate) fn emit_copy(&mut self, fb: &mut FuncBuilder, dest: LocalId, src: Value) {
        self.emit(fb, Instr::Copy { dest, src });
    }

    pub(crate) fn lookup_var(&self, fb: &FuncBuilder, name: &str) -> Option<VarInfo> {
        for scope in fb.scopes.iter().rev() {
            if let Some(info) = scope.get(name) {
                return Some(info.clone());
            }
        }
        None
    }

    pub(crate) fn insert_var(&mut self, fb: &mut FuncBuilder, name: String, info: VarInfo) {
        fb.scopes
            .last_mut()
            .expect("a scope always exists")
            .insert(name, info);
    }

    pub(crate) fn lower_block_stmts(
        &mut self,
        fb: &mut FuncBuilder,
        block: &probably_syntax::Block,
    ) {
        for stmt in &block.stmts {
            if fb.current.is_none() {
                if !fb.unreachable_reported {
                    fb.unreachable_reported = true;
                    self.warnings.push(Warning::new(
                        "unreachable statements after a terminating construct were ignored",
                        stmt.span(),
                    ));
                }
                break;
            }
            self.lower_stmt(fb, stmt);
        }
    }

    fn lower_block_body(&mut self, fb: &mut FuncBuilder, block: &probably_syntax::Block) {
        fb.scopes.push(BTreeMap::new());
        self.lower_block_stmts(fb, block);
        if fb.current.is_some() {
            if let Some(tail) = &block.tail {
                let _ = self.lower_expr(fb, tail, None, tail.span());
            }
        }
        fb.scopes.pop();
    }

    fn lower_stmt(&mut self, fb: &mut FuncBuilder, stmt: &Stmt) {
        match stmt {
            Stmt::Let {
                mutable,
                name,
                name_span,
                ty,
                value,
                span,
            } => {
                let declared = ty
                    .as_ref()
                    .and_then(|t| type_from_expr(t, &mut self.repairs, self.level));
                let (val, mut val_ty) = if let Some(value) = value {
                    let (v, t) = self.lower_expr(fb, value, declared.as_ref(), value.span());
                    (Some(v), Some(t))
                } else {
                    (None, None)
                };
                let local_ty = match (&declared, &val_ty) {
                    (Some(d), _) => d.clone(),
                    (None, Some(t)) if *t != Type::Unit => t.clone(),
                    (None, Some(_)) => Type::Unit,
                    (None, None) => {
                        self.repairs.push(Repair::new(
                            RepairKind::InferType,
                            1,
                            format!("inferred `int` for `{name}` with no initializer"),
                            *name_span,
                        ));
                        Type::Int
                    }
                };
                let value = match val {
                    Some(v) => {
                        let (v, _) = self.coerce(
                            fb,
                            v,
                            val_ty.take().unwrap_or(Type::Unit),
                            &local_ty,
                            *span,
                        );
                        v
                    }
                    None => {
                        self.repairs.push(Repair::new(
                            RepairKind::InsertExpression,
                            1,
                            format!("synthesized a default value for `{name}`"),
                            *span,
                        ));
                        let (v, _) = self.default_value(fb, &local_ty);
                        v
                    }
                };
                let local = self.alloc_local(
                    fb,
                    name.clone(),
                    local_ty.clone(),
                    *mutable,
                    Some(*name_span),
                );
                self.store_value(fb, local, value);
                self.insert_var(
                    fb,
                    name.clone(),
                    VarInfo {
                        local,
                        ty: local_ty,
                        mutable: *mutable,
                    },
                );
            }
            Stmt::Expr { expr, .. } => {
                let _ = self.lower_expr(fb, expr, None, expr.span());
            }
            Stmt::Return { value, span } => {
                let ret = fb.func.ret.clone();
                match (value, &ret) {
                    (Some(v), t) if *t != Type::Unit => {
                        let (val, vty) = self.lower_expr(fb, v, Some(t), v.span());
                        let (val, _) = self.coerce(fb, val, vty, t, v.span());
                        self.terminate(fb, Terminator::Return(Some(val)));
                    }
                    (Some(v), _) => {
                        let _ = self.lower_expr(fb, v, None, v.span());
                        self.terminate(fb, Terminator::Return(None));
                    }
                    (None, Type::Unit) => {
                        self.terminate(fb, Terminator::Return(None));
                    }
                    (None, t) => {
                        self.repairs.push(Repair::new(
                            RepairKind::InsertReturn,
                            2,
                            format!("missing return value for `{t}`; inserted a default"),
                            *span,
                        ));
                        let (val, _) = self.default_value(fb, t);
                        self.terminate(fb, Terminator::Return(Some(val)));
                    }
                }
            }
            Stmt::If(if_stmt) => self.lower_if(fb, if_stmt),
            Stmt::For {
                var,
                var_span,
                iter,
                body,
                span,
            } => self.lower_for(fb, var, *var_span, iter, body, *span),
            Stmt::While { cond, body, span } => {
                let cond_block = self.new_block(fb);
                let body_block = self.new_block(fb);
                let end_block = self.new_block(fb);
                self.emit_jump(fb, cond_block);
                self.switch(fb, cond_block);
                let (c, cty) = self.lower_expr(fb, cond, Some(&Type::Bool), cond.span());
                let (c, _) = self.coerce(fb, c, cty, &Type::Bool, cond.span());
                self.terminate(
                    fb,
                    Terminator::Branch {
                        cond: c,
                        then_block: body_block,
                        else_block: end_block,
                    },
                );
                self.switch(fb, body_block);
                fb.loop_stack.push(LoopLabels {
                    break_block: end_block,
                    continue_block: cond_block,
                });
                self.lower_block_body(fb, body);
                fb.loop_stack.pop();
                if fb.current.is_some() {
                    self.emit_jump(fb, cond_block);
                }
                self.switch(fb, end_block);
                let _ = span;
            }
            Stmt::Break(span) => {
                if let Some(labels) = fb.loop_stack.last().copied() {
                    self.emit_jump(fb, labels.break_block);
                } else {
                    self.repairs.push(Repair::new(
                        RepairKind::RemoveToken,
                        1,
                        "`break` outside a loop was ignored",
                        *span,
                    ));
                }
            }
            Stmt::Continue(span) => {
                if let Some(labels) = fb.loop_stack.last().copied() {
                    self.emit_jump(fb, labels.continue_block);
                } else {
                    self.repairs.push(Repair::new(
                        RepairKind::RemoveToken,
                        1,
                        "`continue` outside a loop was ignored",
                        *span,
                    ));
                }
            }
            Stmt::Block(block) => self.lower_block_body(fb, block),
            Stmt::Empty(_) => {}
        }
    }

    fn lower_if(&mut self, fb: &mut FuncBuilder, if_stmt: &probably_syntax::IfStmt) {
        let (cond, cty) =
            self.lower_expr(fb, &if_stmt.cond, Some(&Type::Bool), if_stmt.cond.span());
        let (cond, _) = self.coerce(fb, cond, cty, &Type::Bool, if_stmt.cond.span());
        let then_block = self.new_block(fb);
        let else_block = self.new_block(fb);
        let merge_block = self.new_block(fb);
        self.terminate(
            fb,
            Terminator::Branch {
                cond,
                then_block,
                else_block,
            },
        );
        self.switch(fb, then_block);
        self.lower_block_body(fb, &if_stmt.then_block);
        let then_falls = fb.current.is_some();
        if then_falls {
            self.emit_jump(fb, merge_block);
        }
        self.switch(fb, else_block);
        if let Some(branch) = &if_stmt.else_branch {
            match branch {
                probably_syntax::ElseBranch::If(nested) => self.lower_if(fb, nested),
                probably_syntax::ElseBranch::Block(block) => self.lower_block_body(fb, block),
            }
        }
        let else_falls = fb.current.is_some();
        if else_falls {
            self.emit_jump(fb, merge_block);
        }
        if then_falls || else_falls {
            self.switch(fb, merge_block);
        } else {
            fb.current = None;
        }
    }

    fn lower_for(
        &mut self,
        fb: &mut FuncBuilder,
        var: &str,
        var_span: Span,
        iter: &Expr,
        body: &probably_syntax::Block,
        span: Span,
    ) {
        enum IterKind {
            Range { start: Value, end: Value },
            Array { array: Value, elem: Type },
            Empty,
        }
        let mut kind = IterKind::Empty;
        if let Expr::Range {
            start,
            end,
            span: rspan,
        } = iter
        {
            let (sv, st) = if let Some(start) = start {
                self.lower_expr(fb, start, Some(&Type::Int), start.span())
            } else {
                (Value::Const(Const::Int(0)), Type::Int)
            };
            let (sv, _) = self.coerce(fb, sv, st, &Type::Int, *rspan);
            let (ev, et) = if let Some(end) = end {
                self.lower_expr(fb, end, Some(&Type::Int), end.span())
            } else {
                self.repairs.push(Repair::new(
                    RepairKind::InsertExpression,
                    2,
                    "range has no end; interpreted as empty",
                    *rspan,
                ));
                (sv.clone(), Type::Int)
            };
            let (ev, _) = self.coerce(fb, ev, et, &Type::Int, *rspan);
            kind = IterKind::Range { start: sv, end: ev };
        } else {
            let (av, aty) = self.lower_expr(fb, iter, None, iter.span());
            match aty {
                Type::Array(inner) => {
                    kind = IterKind::Array {
                        array: av,
                        elem: (*inner).clone(),
                    };
                }
                Type::Str => {
                    self.repairs.push(Repair::new(
                        RepairKind::Other,
                        2,
                        "string iteration is not implemented; loop interpreted as empty",
                        iter.span(),
                    ));
                }
                other => {
                    self.repairs.push(Repair::new(
                        RepairKind::CoerceType,
                        2,
                        format!("cannot iterate over `{other}`; loop interpreted as empty"),
                        iter.span(),
                    ));
                }
            }
        }

        let var_ty = match &kind {
            IterKind::Range { .. } => Type::Int,
            IterKind::Array { elem, .. } => elem.clone(),
            IterKind::Empty => Type::Int,
        };
        let var_local =
            self.alloc_local(fb, var.to_string(), var_ty.clone(), false, Some(var_span));
        let index_local = self.temp(fb, Type::Int);
        let len_local = self.temp(fb, Type::Int);
        match &kind {
            IterKind::Range { start, .. } => {
                self.store_value(fb, var_local, start.clone());
            }
            IterKind::Array { array, .. } => {
                self.emit_const(fb, index_local, Const::Int(0));
                self.emit(
                    fb,
                    Instr::Len {
                        dest: len_local,
                        value: array.clone(),
                    },
                );
            }
            IterKind::Empty => {
                self.emit_const(fb, len_local, Const::Int(0));
                self.emit_const(fb, index_local, Const::Int(0));
            }
        }

        let cond_block = self.new_block(fb);
        let body_block = self.new_block(fb);
        let inc_block = self.new_block(fb);
        let end_block = self.new_block(fb);
        self.emit_jump(fb, cond_block);
        self.switch(fb, cond_block);
        match &kind {
            IterKind::Range { end, .. } => {
                let cmp = self.temp(fb, Type::Bool);
                self.emit(
                    fb,
                    Instr::BinOp {
                        dest: cmp,
                        op: probably_ir::BinOp::Lt,
                        lhs: Value::Local(var_local),
                        rhs: end.clone(),
                    },
                );
                self.terminate(
                    fb,
                    Terminator::Branch {
                        cond: Value::Local(cmp),
                        then_block: body_block,
                        else_block: end_block,
                    },
                );
            }
            IterKind::Array { .. } => {
                let cmp = self.temp(fb, Type::Bool);
                self.emit(
                    fb,
                    Instr::BinOp {
                        dest: cmp,
                        op: probably_ir::BinOp::Lt,
                        lhs: Value::Local(index_local),
                        rhs: Value::Local(len_local),
                    },
                );
                self.terminate(
                    fb,
                    Terminator::Branch {
                        cond: Value::Local(cmp),
                        then_block: body_block,
                        else_block: end_block,
                    },
                );
            }
            IterKind::Empty => {
                self.emit_jump(fb, end_block);
            }
        }

        self.switch(fb, body_block);
        fb.scopes.push(BTreeMap::new());
        if let IterKind::Array { array, .. } = &kind {
            let elem = self.temp(fb, var_ty.clone());
            self.emit(
                fb,
                Instr::Index {
                    dest: elem,
                    array: array.clone(),
                    index: Value::Local(index_local),
                },
            );
            self.emit_copy(fb, var_local, Value::Local(elem));
        }
        fb.scopes.last_mut().unwrap().insert(
            var.to_string(),
            VarInfo {
                local: var_local,
                ty: var_ty,
                mutable: false,
            },
        );
        fb.loop_stack.push(LoopLabels {
            break_block: end_block,
            continue_block: inc_block,
        });
        self.lower_block_stmts(fb, body);
        if fb.current.is_some() {
            if let Some(tail) = &body.tail {
                let _ = self.lower_expr(fb, tail, None, tail.span());
            }
        }
        fb.loop_stack.pop();
        fb.scopes.pop();
        if fb.current.is_some() {
            self.emit_jump(fb, inc_block);
        }

        self.switch(fb, inc_block);
        match &kind {
            IterKind::Range { .. } => {
                let one = self.temp(fb, Type::Int);
                self.emit_const(fb, one, Const::Int(1));
                self.emit(
                    fb,
                    Instr::BinOp {
                        dest: var_local,
                        op: probably_ir::BinOp::Add,
                        lhs: Value::Local(var_local),
                        rhs: Value::Local(one),
                    },
                );
            }
            IterKind::Array { .. } => {
                let one = self.temp(fb, Type::Int);
                self.emit_const(fb, one, Const::Int(1));
                self.emit(
                    fb,
                    Instr::BinOp {
                        dest: index_local,
                        op: probably_ir::BinOp::Add,
                        lhs: Value::Local(index_local),
                        rhs: Value::Local(one),
                    },
                );
            }
            IterKind::Empty => {}
        }
        self.emit_jump(fb, cond_block);
        self.switch(fb, end_block);
        let _ = span;
    }

    // Expression lowering lives in `expr.rs`.

    pub(crate) fn store_value(&mut self, fb: &mut FuncBuilder, dest: LocalId, value: Value) {
        match value {
            Value::Const(c) => self.emit_const(fb, dest, c),
            Value::Local(src) => self.emit_copy(fb, dest, Value::Local(src)),
        }
    }
}

fn alloc_local(
    func: &mut Function,
    name: String,
    ty: Type,
    mutable: bool,
    span: Option<Span>,
) -> LocalId {
    let id = LocalId(func.locals.len() as u32);
    func.locals.push(LocalDecl {
        name,
        ty,
        mutable,
        span,
    });
    id
}

pub(crate) fn default_ast_expr(ty: &Type) -> Expr {
    let span = Span::empty(0);
    match ty {
        Type::Unit => Expr::Unit(span),
        Type::Bool => Expr::Bool(false, span),
        Type::Str => Expr::Str(Vec::new(), span),
        Type::Float | Type::F32 | Type::F64 => Expr::Float(0.0, span),
        Type::Array(_) => Expr::Array(Vec::new(), span),
        _ => Expr::Int(0, span),
    }
}
