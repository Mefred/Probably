//! Contextual identifier repair.
//!
//! This pass runs before lowering, when scopes and the set of visible function
//! names are known.  It turns edit-distance matches into explicit, costed AST
//! edits so that `--emit-source` shows the interpretation that was used.

use crate::options::Budget;
use probably_syntax::{
    similarity_cost, AssignOp, BinOp, Block, ElseBranch, Expr, IfStmt, Item, Program, Repair,
    RepairKind, Stmt, UnOp,
};
use std::collections::{BTreeMap, BTreeSet};

pub const BUILTINS: &[&str] = &[
    "print", "len", "sqrt", "abs", "min", "max", "int", "float", "bool", "byte", "str",
];

pub fn repair_program(
    program: &mut Program,
    level: u8,
    budget: &mut Budget,
    repairs: &mut Vec<Repair>,
) {
    let mut functions = BTreeSet::new();
    dedupe_function_names(program, &mut functions, repairs);
    // Include all top-level function names, including any just renamed.
    for f in program.functions() {
        functions.insert(f.name.clone());
    }
    if level == 0 || budget.exhausted() {
        return;
    }
    let builtin_set: BTreeSet<String> = BUILTINS.iter().map(|s| (*s).to_string()).collect();
    for f in program.functions_mut() {
        let mut scopes: Vec<BTreeMap<String, ()>> = vec![BTreeMap::new()];
        for p in &f.params {
            if !p.is_self {
                scopes[0].insert(p.name.clone(), ());
            }
        }
        walk_block(
            &mut f.body,
            &mut scopes,
            &functions,
            &builtin_set,
            level,
            budget,
            repairs,
        );
    }
    for item in &mut program.items {
        if let Item::Impl(im) = item {
            for method in &mut im.methods {
                let mut scopes: Vec<BTreeMap<String, ()>> = vec![BTreeMap::new()];
                for p in &method.params {
                    scopes[0].insert(p.name.clone(), ());
                }
                walk_block(
                    &mut method.body,
                    &mut scopes,
                    &functions,
                    &builtin_set,
                    level,
                    budget,
                    repairs,
                );
            }
        }
    }
}

fn dedupe_function_names(
    program: &mut Program,
    functions: &mut BTreeSet<String>,
    repairs: &mut Vec<Repair>,
) {
    let reserved: BTreeSet<String> = BUILTINS.iter().map(|s| (*s).to_string()).collect();
    for item in &mut program.items {
        if let Item::Function(f) = item {
            let mut name = f.name.clone();
            if reserved.contains(&name) {
                let new_name = format!("{name}__user");
                repairs.push(
                    Repair::new(
                        RepairKind::ReplaceToken,
                        2,
                        format!(
                            "user function `{name}` shadows a builtin; renamed to `{new_name}`"
                        ),
                        f.name_span,
                    )
                    .with_replacement(new_name.clone()),
                );
                name = new_name;
            }
            if functions.contains(&name) {
                let mut n = 2u32;
                let base = name.clone();
                while functions.contains(&format!("{base}__dup{n}")) {
                    n += 1;
                }
                let new_name = format!("{base}__dup{n}");
                repairs.push(
                    Repair::new(
                        RepairKind::ReplaceToken,
                        2,
                        format!("duplicate function `{base}` renamed to `{new_name}`"),
                        f.name_span,
                    )
                    .with_replacement(new_name.clone()),
                );
                name = new_name;
            }
            if name != f.name {
                f.name = name.clone();
            }
            functions.insert(name);
        } else if let Item::Impl(im) = item {
            for method in &mut im.methods {
                let mut name = method.name.clone();
                if reserved.contains(&name) {
                    name = format!("{name}__method");
                }
                if functions.contains(&name) {
                    let mut n = 2u32;
                    while functions.contains(&format!("{name}__dup{n}")) {
                        n += 1;
                    }
                    name = format!("{name}__dup{n}");
                }
                method.name = name;
            }
        }
    }
}

fn visible_names(scopes: &[BTreeMap<String, ()>]) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for scope in scopes {
        out.extend(scope.keys().cloned());
    }
    out
}

fn best_match(needle: &str, candidates: &BTreeSet<String>) -> Option<(String, u32)> {
    let mut best: Option<(String, u32)> = None;
    for candidate in candidates {
        if candidate == needle {
            continue;
        }
        if let Some(cost) = similarity_cost(needle, candidate) {
            match &best {
                Some((best_name, best_cost)) if (*best_cost, best_name) <= (cost, candidate) => {}
                _ => best = Some((candidate.clone(), cost)),
            }
        }
    }
    best
}

#[allow(clippy::too_many_arguments)]
fn walk_block(
    block: &mut Block,
    scopes: &mut Vec<BTreeMap<String, ()>>,
    functions: &BTreeSet<String>,
    builtins: &BTreeSet<String>,
    level: u8,
    budget: &mut Budget,
    repairs: &mut Vec<Repair>,
) {
    scopes.push(BTreeMap::new());
    for stmt in &mut block.stmts {
        walk_stmt(stmt, scopes, functions, builtins, level, budget, repairs);
    }
    if let Some(tail) = &mut block.tail {
        walk_expr(
            tail, scopes, functions, builtins, level, budget, repairs, false,
        );
    }
    scopes.pop();
}

#[allow(clippy::too_many_arguments)]
fn walk_stmt(
    stmt: &mut Stmt,
    scopes: &mut Vec<BTreeMap<String, ()>>,
    functions: &BTreeSet<String>,
    builtins: &BTreeSet<String>,
    level: u8,
    budget: &mut Budget,
    repairs: &mut Vec<Repair>,
) {
    match stmt {
        Stmt::Let { name, value, .. } => {
            if let Some(value) = value {
                walk_expr(
                    value, scopes, functions, builtins, level, budget, repairs, false,
                );
            }
            scopes.last_mut().unwrap().insert(name.clone(), ());
        }
        Stmt::Expr { expr, .. } => {
            walk_expr(
                expr, scopes, functions, builtins, level, budget, repairs, false,
            );
        }
        Stmt::Return { value, .. } => {
            if let Some(value) = value {
                walk_expr(
                    value, scopes, functions, builtins, level, budget, repairs, false,
                );
            }
        }
        Stmt::If(if_stmt) => walk_if(if_stmt, scopes, functions, builtins, level, budget, repairs),
        Stmt::For {
            var, iter, body, ..
        } => {
            walk_expr(
                iter, scopes, functions, builtins, level, budget, repairs, false,
            );
            scopes.push(BTreeMap::new());
            scopes.last_mut().unwrap().insert(var.clone(), ());
            walk_block(body, scopes, functions, builtins, level, budget, repairs);
            scopes.pop();
        }
        Stmt::While { cond, body, .. } => {
            walk_expr(
                cond, scopes, functions, builtins, level, budget, repairs, false,
            );
            walk_block(body, scopes, functions, builtins, level, budget, repairs);
        }
        Stmt::Block(block) => {
            walk_block(block, scopes, functions, builtins, level, budget, repairs);
        }
        Stmt::Break(_) | Stmt::Continue(_) | Stmt::Empty(_) => {}
    }
}

fn walk_if(
    if_stmt: &mut IfStmt,
    scopes: &mut Vec<BTreeMap<String, ()>>,
    functions: &BTreeSet<String>,
    builtins: &BTreeSet<String>,
    level: u8,
    budget: &mut Budget,
    repairs: &mut Vec<Repair>,
) {
    walk_expr(
        &mut if_stmt.cond,
        scopes,
        functions,
        builtins,
        level,
        budget,
        repairs,
        false,
    );
    walk_block(
        &mut if_stmt.then_block,
        scopes,
        functions,
        builtins,
        level,
        budget,
        repairs,
    );
    if let Some(branch) = &mut if_stmt.else_branch {
        match branch {
            ElseBranch::If(nested) => {
                walk_if(nested, scopes, functions, builtins, level, budget, repairs)
            }
            ElseBranch::Block(block) => {
                walk_block(block, scopes, functions, builtins, level, budget, repairs)
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn walk_expr(
    expr: &mut Expr,
    scopes: &mut Vec<BTreeMap<String, ()>>,
    functions: &BTreeSet<String>,
    builtins: &BTreeSet<String>,
    level: u8,
    budget: &mut Budget,
    repairs: &mut Vec<Repair>,
    _callee: bool,
) {
    match expr {
        Expr::Call { callee, args, .. } => {
            if let Expr::Ident(name, span) = callee.as_mut() {
                let known = functions.contains(name) || builtins.contains(name);
                if !known && level >= 1 && budget.charge(1) {
                    let mut candidates = functions.clone();
                    candidates.extend(builtins.iter().cloned());
                    if let Some((replacement, cost)) = best_match(name, &candidates) {
                        let old = name.clone();
                        *name = replacement.clone();
                        repairs.push(
                            Repair::new(
                                RepairKind::CorrectIdentifier,
                                cost,
                                format!("inferred function `{replacement}` from `{old}`"),
                                *span,
                            )
                            .with_replacement(replacement),
                        );
                    }
                }
            } else {
                walk_expr(
                    callee, scopes, functions, builtins, level, budget, repairs, true,
                );
            }
            for arg in args {
                walk_expr(
                    arg, scopes, functions, builtins, level, budget, repairs, false,
                );
            }
        }
        Expr::Ident(name, span) => {
            if scopes.iter().rev().any(|scope| scope.contains_key(name)) {
                return;
            }
            if level >= 1 && budget.charge(1) {
                let candidates = visible_names(scopes);
                if let Some((replacement, cost)) = best_match(name, &candidates) {
                    let old = name.clone();
                    *name = replacement.clone();
                    repairs.push(
                        Repair::new(
                            RepairKind::CorrectIdentifier,
                            cost,
                            format!("resolved `{old}` to `{replacement}`"),
                            *span,
                        )
                        .with_replacement(replacement),
                    );
                }
            }
        }
        Expr::Array(elems, _) => {
            for e in elems {
                walk_expr(
                    e, scopes, functions, builtins, level, budget, repairs, false,
                );
            }
        }
        Expr::Unary { expr, .. } => walk_expr(
            expr, scopes, functions, builtins, level, budget, repairs, false,
        ),
        Expr::Binary { lhs, rhs, .. } => {
            walk_expr(
                lhs, scopes, functions, builtins, level, budget, repairs, false,
            );
            walk_expr(
                rhs, scopes, functions, builtins, level, budget, repairs, false,
            );
        }
        Expr::Assign { target, value, .. } => {
            walk_expr(
                target, scopes, functions, builtins, level, budget, repairs, false,
            );
            walk_expr(
                value, scopes, functions, builtins, level, budget, repairs, false,
            );
        }
        Expr::Index { base, index, .. } => {
            walk_expr(
                base, scopes, functions, builtins, level, budget, repairs, false,
            );
            walk_expr(
                index, scopes, functions, builtins, level, budget, repairs, false,
            );
        }
        Expr::Field { base, .. } => walk_expr(
            base, scopes, functions, builtins, level, budget, repairs, false,
        ),
        Expr::Paren(inner, _) => walk_expr(
            inner, scopes, functions, builtins, level, budget, repairs, false,
        ),
        Expr::Range { start, end, .. } => {
            if let Some(start) = start {
                walk_expr(
                    start, scopes, functions, builtins, level, budget, repairs, false,
                );
            }
            if let Some(end) = end {
                walk_expr(
                    end, scopes, functions, builtins, level, budget, repairs, false,
                );
            }
        }
        Expr::Int(_, _)
        | Expr::Float(_, _)
        | Expr::Bool(_, _)
        | Expr::Str(_, _)
        | Expr::Unit(_) => {}
    }
    let _: Option<UnOp> = None;
    let _: Option<BinOp> = None;
    let _: Option<AssignOp> = None;
}
