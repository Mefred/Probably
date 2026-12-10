//! Whole-program signature inference.
//!
//! Untyped parameters and return types are inferred from annotations, call
//! sites, literals and arithmetic context.  The analysis is a bounded fixed
//! point: it never performs unrestricted search.

use crate::options::Budget;
use probably_ir::{FuncId, Type};
use probably_syntax::{
    BinOp, Block, ElseBranch, Expr, IfStmt, Program, Repair, RepairKind, Span, Stmt, TypeExpr, UnOp,
};
use std::collections::BTreeMap;

#[derive(Clone, Debug)]
pub struct SigParam {
    pub name: String,
    pub ty: Option<Type>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct Signature {
    pub name: String,
    pub params: Vec<SigParam>,
    pub ret: Option<Type>,
    pub ret_explicit: bool,
    pub span: Span,
    pub file: Option<String>,
    pub synthesized: bool,
    pub id: Option<FuncId>,
}

impl Signature {
    pub fn param_types(&self) -> Vec<Type> {
        self.params
            .iter()
            .map(|p| p.ty.clone().unwrap_or(Type::Int))
            .collect()
    }

    pub fn ret_type(&self) -> Type {
        self.ret.clone().unwrap_or(Type::Unit)
    }
}

pub fn type_from_expr(expr: &TypeExpr, repairs: &mut Vec<Repair>, level: u8) -> Option<Type> {
    match expr {
        TypeExpr::Named(name, span) => {
            if let Some(ty) = Type::parse(name) {
                Some(ty)
            } else {
                if level >= 1 {
                    repairs.push(Repair::new(
                        RepairKind::InferType,
                        1,
                        format!("unknown type `{name}`; type will be inferred"),
                        *span,
                    ));
                }
                None
            }
        }
        TypeExpr::Array(inner, span) => {
            let inner = type_from_expr(inner, repairs, level).unwrap_or(Type::Int);
            if matches!(inner, Type::Array(_)) {
                repairs.push(Repair::new(
                    RepairKind::InferType,
                    2,
                    "nested array types are not supported; using a one-level array",
                    *span,
                ));
                return Some(Type::array(Type::Int));
            }
            Some(Type::array(inner))
        }
    }
}

pub fn collect_signatures(
    program: &Program,
    repairs: &mut Vec<Repair>,
    level: u8,
) -> Vec<Signature> {
    let mut out = Vec::new();
    for f in program.functions() {
        let params = f
            .params
            .iter()
            .map(|p| SigParam {
                name: p.name.clone(),
                ty: p
                    .ty
                    .as_ref()
                    .and_then(|t| type_from_expr(t, repairs, level)),
                span: p.name_span,
            })
            .collect();
        let ret = f
            .ret
            .as_ref()
            .and_then(|t| type_from_expr(t, repairs, level));
        out.push(Signature {
            name: f.name.clone(),
            params,
            ret,
            ret_explicit: f.ret.is_some(),
            span: f.span,
            file: f.file.clone(),
            synthesized: f.synthesized,
            id: None,
        });
    }
    out
}

/// Infer as much as possible.  Returns deterministic notes explaining defaults.
pub fn infer_signatures(
    program: &Program,
    sigs: &mut [Signature],
    level: u8,
    budget: &mut Budget,
    repairs: &mut Vec<Repair>,
    warnings: &mut Vec<probably_syntax::Warning>,
) {
    if sigs.is_empty() {
        return;
    }
    let mut index: BTreeMap<String, usize> = BTreeMap::new();
    for (i, s) in sigs.iter().enumerate() {
        index.entry(s.name.clone()).or_insert(i);
    }

    let max_rounds = if level >= 1 { 8usize } else { 0 };
    for _ in 0..max_rounds {
        if budget.exhausted() {
            break;
        }
        let snapshot: Vec<Signature> = sigs.to_vec();
        let mut param_updates: Vec<(usize, usize, Type)> = Vec::new();
        let mut ret_updates: Vec<(usize, Option<Type>)> = Vec::new();
        for f in program.functions() {
            let Some(&si) = index.get(&f.name) else {
                continue;
            };
            if sigs[si].synthesized {
                continue;
            }
            let mut env = BTreeMap::new();
            for p in &sigs[si].params {
                if let Some(ty) = &p.ty {
                    env.insert(p.name.clone(), ty.clone());
                } else if (1..2).contains(&level) {
                    // At level 1 inference is local: untyped parameters get a
                    // provisional integer type so returns and locals can still
                    // be inferred without cross-function call-site analysis.
                    env.insert(p.name.clone(), Type::Int);
                }
            }
            let mut returns = Vec::new();
            let mut tail = None;
            let mut ctx = InferCtx {
                sigs: &snapshot,
                index: &index,
                budget,
                level,
                param_updates: &mut param_updates,
            };
            walk_block(&f.body, &mut env, &mut returns, &mut tail, &mut ctx, si);
            if sigs[si].ret.is_none() && !sigs[si].ret_explicit {
                let mut inferred = tail;
                for ty in returns {
                    inferred = match inferred {
                        Some(a) => common_type(&a, &ty),
                        None => Some(ty),
                    };
                }
                if inferred.is_some() {
                    ret_updates.push((si, inferred));
                }
            }
        }
        let mut changed = false;
        for (si, pi, ty) in param_updates {
            if let Some(param) = sigs.get_mut(si).and_then(|s| s.params.get_mut(pi)) {
                if param.ty.is_none() {
                    param.ty = Some(ty);
                    changed = true;
                    budget.charge(1);
                }
            }
        }
        for (si, ty) in ret_updates {
            if let Some(sig) = sigs.get_mut(si) {
                if sig.ret.is_none() {
                    if let Some(ty) = ty {
                        sig.ret = Some(ty);
                        changed = true;
                        budget.charge(1);
                    }
                }
            }
        }
        if !changed {
            break;
        }
    }

    // Defaults for parameters with no evidence at all.
    for sig in sigs.iter_mut() {
        for p in &mut sig.params {
            if p.ty.is_none() {
                p.ty = Some(Type::Int);
                let message = if level == 0 {
                    format!(
                        "untyped parameter `{}` of `{}` defaults to int",
                        p.name, sig.name
                    )
                } else {
                    format!(
                        "inferred integer type for parameter `{}` of `{}`",
                        p.name, sig.name
                    )
                };
                warnings.push(probably_syntax::Warning::new(message, p.span));
            }
        }
        if sig.ret.is_none() && !sig.ret_explicit {
            sig.ret = Some(Type::Unit);
        }
    }
    let _ = repairs;
}

struct InferCtx<'a> {
    sigs: &'a [Signature],
    index: &'a BTreeMap<String, usize>,
    budget: &'a mut Budget,
    level: u8,
    param_updates: &'a mut Vec<(usize, usize, Type)>,
}

fn builtin_ret(
    name: &str,
    args: &[Expr],
    ctx: &mut InferCtx<'_>,
    env: &BTreeMap<String, Type>,
) -> Option<Type> {
    match name {
        "print" => Some(Type::Unit),
        "len" => Some(Type::Int),
        "sqrt" => Some(Type::Float),
        "abs" => args.first().and_then(|a| infer_expr(a, env, ctx)),
        "min" | "max" => {
            let a = args.first().and_then(|a| infer_expr(a, env, ctx));
            let b = args.get(1).and_then(|b| infer_expr(b, env, ctx));
            match (a, b) {
                (Some(a), Some(b)) => common_type(&a, &b),
                (Some(a), _) => Some(a),
                (_, Some(b)) => Some(b),
                _ => None,
            }
        }
        "int" => Some(Type::Int),
        "float" => Some(Type::Float),
        "bool" => Some(Type::Bool),
        "byte" => Some(Type::Byte),
        "str" => Some(Type::Str),
        _ => None,
    }
}

fn infer_expr(expr: &Expr, env: &BTreeMap<String, Type>, ctx: &mut InferCtx<'_>) -> Option<Type> {
    match expr {
        Expr::Int(_, _) => Some(Type::Int),
        Expr::Float(_, _) => Some(Type::Float),
        Expr::Bool(_, _) => Some(Type::Bool),
        Expr::Str(_, _) => Some(Type::Str),
        Expr::Unit(_) => Some(Type::Unit),
        Expr::Ident(name, _) => env.get(name).cloned(),
        Expr::Array(elems, _) => {
            let mut ty: Option<Type> = None;
            for e in elems {
                if let Some(t) = infer_expr(e, env, ctx) {
                    ty = match ty {
                        Some(a) => common_type(&a, &t),
                        None => Some(t),
                    };
                }
            }
            ty.map(Type::array)
        }
        Expr::Unary { op, expr, .. } => match op {
            UnOp::Not => Some(Type::Bool),
            UnOp::Neg => infer_expr(expr, env, ctx),
        },
        Expr::Binary { op, lhs, rhs, .. } => match op {
            BinOp::And | BinOp::Or => Some(Type::Bool),
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                Some(Type::Bool)
            }
            BinOp::Add => {
                let a = infer_expr(lhs, env, ctx);
                let b = infer_expr(rhs, env, ctx);
                if a == Some(Type::Str) && b == Some(Type::Str) {
                    Some(Type::Str)
                } else {
                    match (a, b) {
                        (Some(a), Some(b)) => common_type(&a, &b),
                        (Some(a), _) => Some(a),
                        (_, Some(b)) => Some(b),
                        _ => None,
                    }
                }
            }
            BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Rem => {
                let a = infer_expr(lhs, env, ctx);
                let b = infer_expr(rhs, env, ctx);
                match (a, b) {
                    (Some(a), Some(b)) => common_type(&a, &b),
                    (Some(a), _) => Some(a),
                    (_, Some(b)) => Some(b),
                    _ => None,
                }
            }
        },
        Expr::Assign { target, value, .. } => {
            let _ = infer_expr(value, env, ctx);
            infer_expr(target, env, ctx)
        }
        Expr::Call { callee, args, .. } => {
            if let Expr::Ident(name, _) = callee.as_ref() {
                if let Some(ret) = builtin_ret(name, args, ctx, env) {
                    // Still walk arguments for call-site constraints.
                    for a in args {
                        let _ = infer_expr(a, env, ctx);
                    }
                    return Some(ret);
                }
                if let Some(&si) = ctx.index.get(name) {
                    let param_count = ctx.sigs[si].params.len();
                    if ctx.level >= 1 {
                        ctx.budget.charge(1);
                    }
                    for (i, arg) in args.iter().enumerate() {
                        let at = infer_expr(arg, env, ctx);
                        if i < param_count {
                            if let (Some(at), None) = (at, ctx.sigs[si].params[i].ty.clone()) {
                                if ctx.level >= 1 {
                                    ctx.param_updates.push((si, i, at));
                                }
                            }
                        }
                    }
                    return ctx.sigs[si].ret.clone();
                }
                for a in args {
                    let _ = infer_expr(a, env, ctx);
                }
                return None;
            }
            let _ = infer_expr(callee, env, ctx);
            for a in args {
                let _ = infer_expr(a, env, ctx);
            }
            None
        }
        Expr::Index { base, index, .. } => {
            let _ = infer_expr(index, env, ctx);
            match infer_expr(base, env, ctx) {
                Some(Type::Array(inner)) => Some(*inner),
                Some(Type::Str) => Some(Type::Byte),
                _ => None,
            }
        }
        Expr::Field { .. } => None,
        Expr::Paren(inner, _) => infer_expr(inner, env, ctx),
        Expr::Range { .. } => None,
    }
}

fn walk_block(
    block: &Block,
    env: &mut BTreeMap<String, Type>,
    returns: &mut Vec<Type>,
    tail: &mut Option<Type>,
    ctx: &mut InferCtx<'_>,
    _sig_index: usize,
) {
    for stmt in &block.stmts {
        match stmt {
            Stmt::Let {
                name, ty, value, ..
            } => {
                let declared = ty.as_ref().and_then(simple_type);
                let inferred = value.as_ref().and_then(|v| infer_expr(v, env, ctx));
                if let Some(ty) = declared.or(inferred) {
                    env.insert(name.clone(), ty);
                }
            }
            Stmt::Expr { expr, .. } => {
                let _ = infer_expr(expr, env, ctx);
            }
            Stmt::Return { value, .. } => {
                if let Some(v) = value {
                    if let Some(ty) = infer_expr(v, env, ctx) {
                        returns.push(ty);
                    }
                } else {
                    returns.push(Type::Unit);
                }
            }
            Stmt::If(if_stmt) => walk_if(if_stmt, env, returns, tail, ctx),
            Stmt::For {
                var, iter, body, ..
            } => {
                let iter_ty = infer_expr(iter, env, ctx);
                let var_ty = match &iter_ty {
                    Some(Type::Array(inner)) => (**inner).clone(),
                    Some(Type::Str) => Type::Byte,
                    _ => Type::Int,
                };
                let mut child = env.clone();
                child.insert(var.clone(), var_ty);
                walk_block(body, &mut child, returns, tail, ctx, 0);
            }
            Stmt::While { cond, body, .. } => {
                let _ = infer_expr(cond, env, ctx);
                let mut child = env.clone();
                walk_block(body, &mut child, returns, tail, ctx, 0);
            }
            Stmt::Block(block) => {
                let mut child = env.clone();
                walk_block(block, &mut child, returns, tail, ctx, 0);
            }
            Stmt::Break(_) | Stmt::Continue(_) | Stmt::Empty(_) => {}
        }
    }
    if let Some(t) = &block.tail {
        if let Some(ty) = infer_expr(t, env, ctx) {
            *tail = match tail.take() {
                Some(prev) => common_type(&prev, &ty),
                None => Some(ty),
            };
        }
    }
}

fn walk_if(
    if_stmt: &IfStmt,
    env: &mut BTreeMap<String, Type>,
    returns: &mut Vec<Type>,
    tail: &mut Option<Type>,
    ctx: &mut InferCtx<'_>,
) {
    let _ = infer_expr(&if_stmt.cond, env, ctx);
    let mut then_env = env.clone();
    walk_block(&if_stmt.then_block, &mut then_env, returns, tail, ctx, 0);
    if let Some(branch) = &if_stmt.else_branch {
        match branch {
            ElseBranch::If(nested) => walk_if(nested, env, returns, tail, ctx),
            ElseBranch::Block(block) => {
                let mut else_env = env.clone();
                walk_block(block, &mut else_env, returns, tail, ctx, 0);
            }
        }
    }
}

fn simple_type(t: &TypeExpr) -> Option<Type> {
    match t {
        TypeExpr::Named(name, _) => Type::parse(name),
        TypeExpr::Array(inner, _) => simple_type(inner).map(Type::array),
    }
}

/// Deterministic least common supertype for inference.
pub fn common_type(a: &Type, b: &Type) -> Option<Type> {
    if a == b {
        return Some(a.clone());
    }
    if a.is_numeric() && b.is_numeric() {
        if a.is_float() || b.is_float() {
            if matches!(a, Type::F32) && matches!(b, Type::F32) {
                return Some(Type::F32);
            }
            if matches!(a, Type::F64 | Type::Float) || matches!(b, Type::F64 | Type::Float) {
                return Some(Type::Float);
            }
            return Some(Type::Float);
        }
        if matches!(a, Type::Int | Type::I64 | Type::I32 | Type::I16 | Type::I8)
            || matches!(b, Type::Int | Type::I64 | Type::I32 | Type::I16 | Type::I8)
        {
            return Some(Type::Int);
        }
        return Some(Type::U64);
    }
    match (a, b) {
        (Type::Array(x), Type::Array(y)) => common_type(x, y).map(Type::array),
        _ => None,
    }
}

/// Infer the type of a simple expression without mutating signatures.  Used by
/// lowering to choose operand contexts before both sides have been lowered.
pub fn static_expr_type(
    expr: &Expr,
    env: &BTreeMap<String, Type>,
    sigs: &[Signature],
    index: &BTreeMap<String, usize>,
) -> Option<Type> {
    let mut budget = Budget::new(u64::MAX);
    let mut updates = Vec::new();
    let mut ctx = InferCtx {
        sigs,
        index,
        budget: &mut budget,
        level: 3,
        param_updates: &mut updates,
    };
    infer_expr(expr, env, &mut ctx)
}
