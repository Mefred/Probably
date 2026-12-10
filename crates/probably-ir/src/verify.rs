//! IR verifier.
//!
//! The verifier enforces explicit types, valid symbols, well-formed control
//! flow, returns that match signatures, printable operands, and definite
//! assignment on every reachable path.  Nothing reaches an interpreter or a
//! native backend without passing this module.

use crate::ir::*;
use crate::types::Type;
use std::collections::{BTreeSet, HashSet, VecDeque};
use std::fmt;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifyError {
    pub function: Option<String>,
    pub message: String,
}

impl fmt::Display for VerifyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.function {
            Some(name) => write!(f, "in `{name}`: {}", self.message),
            None => f.write_str(&self.message),
        }
    }
}

impl std::error::Error for VerifyError {}

pub fn verify(module: &Module) -> Result<(), Vec<VerifyError>> {
    let mut errors = Vec::new();
    if module.functions.is_empty() {
        errors.push(err(None, "module has no functions"));
        return Err(errors);
    }
    if module.entry.index() >= module.functions.len() {
        errors.push(err(None, "entry function id is out of range"));
        return Err(errors);
    }

    let mut names = HashSet::new();
    for (i, f) in module.functions.iter().enumerate() {
        if f.name.is_empty() {
            errors.push(err(Some(format!("#{i}")), "function name is empty"));
        }
        if !names.insert(f.name.clone()) {
            errors.push(err(
                Some(f.name.clone()),
                format!("duplicate function name `{}`", f.name),
            ));
        }
    }

    for f in &module.functions {
        verify_function(module, f, &mut errors);
    }

    let entry = module.entry_function();
    if !entry.params.is_empty() {
        errors.push(err(
            Some(entry.name.clone()),
            "entry function must not take parameters",
        ));
    }
    if entry.ret != Type::Unit {
        errors.push(err(
            Some(entry.name.clone()),
            "entry function must return unit",
        ));
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

fn err(function: Option<String>, message: impl Into<String>) -> VerifyError {
    VerifyError {
        function,
        message: message.into(),
    }
}

fn verify_function(module: &Module, f: &Function, errors: &mut Vec<VerifyError>) {
    let name = Some(f.name.clone());
    if f.blocks.is_empty() {
        errors.push(err(name.clone(), "function has no blocks"));
        return;
    }
    if f.entry.index() >= f.blocks.len() {
        errors.push(err(name.clone(), "entry block is out of range"));
        return;
    }

    for (i, local) in f.locals.iter().enumerate() {
        let _ = i;
        if let Type::Array(inner) = &local.ty {
            if matches!(**inner, Type::Array(_)) {
                errors.push(err(
                    name.clone(),
                    format!(
                        "local `{}` has a nested array type, which this version does not support",
                        local.name
                    ),
                ));
            }
        }
    }

    let mut seen_params = HashSet::new();
    for param in &f.params {
        if param.index() >= f.locals.len() {
            errors.push(err(name.clone(), "parameter local is out of range"));
        } else {
            if !seen_params.insert(param.0) {
                errors.push(err(name.clone(), "duplicate parameter local"));
            }
            if !f.locals[param.index()].mutable {
                errors.push(err(
                    name.clone(),
                    "parameter locals must be mutable for IR assignment",
                ));
            }
        }
    }

    for (bi, block) in f.blocks.iter().enumerate() {
        for instr in &block.instrs {
            if let Some(dest) = instr.dest() {
                if dest.index() >= f.locals.len() {
                    errors.push(err(
                        name.clone(),
                        format!("block {bi}: destination local {} is out of range", dest.0),
                    ));
                }
            }
            check_instr(module, f, instr, bi, errors);
        }
        check_terminator(module, f, &block.term, bi, errors);
    }

    check_definite_assignment(f, errors);
}

fn check_instr(
    module: &Module,
    f: &Function,
    instr: &Instr,
    block: usize,
    errors: &mut Vec<VerifyError>,
) {
    let name = Some(f.name.clone());
    let dest_ty = |dest: LocalId| f.local_type(dest).cloned();

    match instr {
        Instr::Const { dest, value } => {
            if let Some(ty) = dest_ty(*dest) {
                if !value.fits(&ty) {
                    errors.push(err(
                        name,
                        format!(
                            "block {block}: constant `{value:?}` does not fit local type `{ty}`"
                        ),
                    ));
                }
            }
        }
        Instr::Copy { dest, src } => {
            if let (Some(d), Some(s)) = (dest_ty(*dest), value_type(f, src)) {
                if !value_fits(src, &s, &d) {
                    errors.push(err(
                        name,
                        format!("block {block}: cannot copy `{s}` into `{d}`"),
                    ));
                }
            }
        }
        Instr::BinOp { dest, op, lhs, rhs } => {
            let Some(dt) = dest_ty(*dest) else { return };
            let Some(lt) = value_type(f, lhs) else { return };
            let Some(rt) = value_type(f, rhs) else { return };
            match op {
                BinOp::Add
                | BinOp::Sub
                | BinOp::Mul
                | BinOp::Div
                | BinOp::Rem
                | BinOp::Min
                | BinOp::Max => {
                    if *op == BinOp::Add && lt == Type::Str && rt == Type::Str {
                        if dt != Type::Str {
                            errors.push(err(
                                name,
                                format!("block {block}: string addition must produce `str`"),
                            ));
                        }
                    } else {
                        let common = common_numeric(f, lhs, &lt, rhs, &rt);
                        match common {
                            Some(ty) if ty == dt && ty.is_numeric() => {}
                            Some(ty) => errors.push(err(
                                name.clone(),
                                format!("block {block}: arithmetic on `{ty}` produced `{dt}`"),
                            )),
                            None => errors.push(err(
                                name.clone(),
                                format!(
                                    "block {block}: invalid arithmetic operands `{lt}` and `{rt}`"
                                ),
                            )),
                        }
                    }
                }
                BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                    if dt != Type::Bool {
                        errors.push(err(
                            name.clone(),
                            format!("block {block}: comparison must produce `bool`"),
                        ));
                    }
                    let compatible = lt == rt
                        || (lt.is_numeric() && rt.is_numeric())
                        || (matches!(op, BinOp::Eq | BinOp::Ne)
                            && lt == Type::Bool
                            && rt == Type::Bool)
                        || (matches!(
                            op,
                            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge
                        ) && lt == Type::Str
                            && rt == Type::Str);
                    if !compatible {
                        errors.push(err(
                            name,
                            format!("block {block}: cannot compare `{lt}` with `{rt}`"),
                        ));
                    }
                }
            }
        }
        Instr::UnOp { dest, op, value } => {
            let Some(dt) = dest_ty(*dest) else { return };
            let Some(vt) = value_type(f, value) else {
                return;
            };
            match op {
                UnOp::Neg => {
                    if !vt.is_numeric() || dt != vt {
                        errors.push(err(
                            name,
                            format!(
                                "block {block}: unary neg requires numeric value of the same type"
                            ),
                        ));
                    }
                }
                UnOp::Not => {
                    if vt != Type::Bool || dt != Type::Bool {
                        errors.push(err(name, format!("block {block}: `!` requires `bool`")));
                    }
                }
                UnOp::Sqrt => {
                    if !vt.is_float() || dt != vt {
                        errors.push(err(
                            name,
                            format!("block {block}: `sqrt` requires a float value"),
                        ));
                    }
                }
                UnOp::Abs => {
                    if !vt.is_numeric() || dt != vt {
                        errors.push(err(
                            name,
                            format!("block {block}: `abs` requires a numeric value"),
                        ));
                    }
                }
            }
        }
        Instr::Convert {
            dest,
            from,
            to,
            value,
        } => {
            if dest_ty(*dest).as_ref() != Some(to) {
                errors.push(err(
                    name.clone(),
                    format!("block {block}: conversion destination is not `{to}`"),
                ));
            }
            if let Some(vt) = value_type(f, value) {
                if !value_fits(value, &vt, from) {
                    errors.push(err(
                        name.clone(),
                        format!("block {block}: conversion source is not `{from}`"),
                    ));
                }
            }
            if from != to && !conversion_allowed(from, to) {
                errors.push(err(
                    name,
                    format!("block {block}: unsupported conversion `{from}` -> `{to}`"),
                ));
            }
        }
        Instr::Call { dest, func, args } => {
            let callee = &module.functions[func.index()];
            if args.len() != callee.params.len() {
                errors.push(err(
                    name.clone(),
                    format!(
                        "block {block}: call to `{}` expects {} argument(s), got {}",
                        callee.name,
                        callee.params.len(),
                        args.len()
                    ),
                ));
            } else {
                for (arg, param) in args.iter().zip(&callee.params) {
                    let pty = callee.locals[param.index()].ty.clone();
                    if let Some(aty) = value_type(f, arg) {
                        if !value_fits(arg, &aty, &pty) {
                            errors.push(err(
                                name.clone(),
                                format!(
                                    "block {block}: argument type `{aty}` does not fit parameter type `{pty}`"
                                ),
                            ));
                        }
                    }
                }
            }
            if let Some(dest) = dest {
                if let Some(dt) = dest_ty(*dest) {
                    if dt != callee.ret {
                        errors.push(err(
                            name.clone(),
                            format!(
                                "block {block}: call result `{}` does not fit destination `{dt}`",
                                callee.ret
                            ),
                        ));
                    }
                }
            }
        }
        Instr::Print { value } => {
            if let Some(vt) = value_type(f, value) {
                if !vt.is_printable() {
                    errors.push(err(
                        name,
                        format!("block {block}: type `{vt}` is not printable"),
                    ));
                }
            }
        }
        Instr::MakeArray {
            dest,
            elem_ty,
            elems,
        } => {
            if dest_ty(*dest).as_ref() != Some(&Type::array(elem_ty.clone())) {
                errors.push(err(
                    name.clone(),
                    format!("block {block}: array destination does not match element type"),
                ));
            }
            if matches!(elem_ty, Type::Array(_)) {
                errors.push(err(
                    name.clone(),
                    format!("block {block}: nested arrays are not supported"),
                ));
            }
            for elem in elems {
                if let Some(et) = value_type(f, elem) {
                    if !value_fits(elem, &et, elem_ty) {
                        errors.push(err(
                            name.clone(),
                            format!("block {block}: array element `{et}` does not fit `{elem_ty}`"),
                        ));
                    }
                }
            }
        }
        Instr::Index { dest, array, index } => {
            let Some(at) = value_type(f, array) else {
                return;
            };
            let Some(it) = value_type(f, index) else {
                return;
            };
            if it != Type::Int && !matches!(index, Value::Const(Const::Int(_))) {
                errors.push(err(
                    name.clone(),
                    format!("block {block}: index must be `int`"),
                ));
            }
            match at {
                Type::Array(inner) => {
                    if dest_ty(*dest).as_ref() != Some(inner.as_ref()) {
                        errors.push(err(
                            name,
                            format!("block {block}: index result does not match element type"),
                        ));
                    }
                }
                other => errors.push(err(name, format!("block {block}: cannot index `{other}`"))),
            }
        }
        Instr::SetIndex {
            array,
            index,
            value,
        } => {
            let Some(at) = value_type(f, array) else {
                return;
            };
            let Some(it) = value_type(f, index) else {
                return;
            };
            if it != Type::Int && !matches!(index, Value::Const(Const::Int(_))) {
                errors.push(err(
                    name.clone(),
                    format!("block {block}: index must be `int`"),
                ));
            }
            match at {
                Type::Array(inner) => {
                    if let Some(vt) = value_type(f, value) {
                        if !value_fits(value, &vt, &inner) {
                            errors.push(err(
                                name.clone(),
                                format!(
                                    "block {block}: assigned value does not fit array element type"
                                ),
                            ));
                        }
                    }
                }
                other => errors.push(err(
                    name,
                    format!("block {block}: cannot assign through index of `{other}`"),
                )),
            }
        }
        Instr::Len { dest, value } => {
            if dest_ty(*dest) != Some(Type::Int) {
                errors.push(err(
                    name.clone(),
                    format!("block {block}: `len` must produce `int`"),
                ));
            }
            if let Some(vt) = value_type(f, value) {
                if !matches!(vt, Type::Array(_) | Type::Str) {
                    errors.push(err(
                        name,
                        format!("block {block}: `len` requires an array or string"),
                    ));
                }
            }
        }
    }
}

fn check_terminator(
    module: &Module,
    f: &Function,
    term: &Terminator,
    block: usize,
    errors: &mut Vec<VerifyError>,
) {
    let name = Some(f.name.clone());
    match term {
        Terminator::Jump(target) => {
            if target.index() >= f.blocks.len() {
                errors.push(err(
                    name,
                    format!("block {block}: jump target {} is out of range", target.0),
                ));
            }
        }
        Terminator::Branch {
            cond,
            then_block,
            else_block,
        } => {
            if let Some(ct) = value_type(f, cond) {
                if ct != Type::Bool {
                    errors.push(err(
                        name.clone(),
                        format!("block {block}: branch condition must be `bool`"),
                    ));
                }
            }
            if then_block.index() >= f.blocks.len() || else_block.index() >= f.blocks.len() {
                errors.push(err(
                    name,
                    format!("block {block}: branch target is out of range"),
                ));
            }
        }
        Terminator::Return(value) => match (value, &f.ret) {
            (None, Type::Unit) => {}
            (Some(v), ty) => {
                if let Some(vt) = value_type(f, v) {
                    if !value_fits(v, &vt, ty) {
                        errors.push(err(
                            name,
                            format!("block {block}: return type `{vt}` does not fit `{ty}`"),
                        ));
                    }
                }
            }
            (None, ty) => errors.push(err(
                name,
                format!("block {block}: missing return value for `{ty}`"),
            )),
        },
        Terminator::Unreachable => {}
    }
    let _ = module;
}

fn value_type(f: &Function, v: &Value) -> Option<Type> {
    match v {
        Value::Local(id) => f.local_type(*id).cloned(),
        Value::Const(c) => Some(c.ty()),
    }
}

fn value_fits(value: &Value, actual: &Type, expected: &Type) -> bool {
    if actual == expected {
        return true;
    }
    match value {
        Value::Const(Const::Int(_)) => expected.is_integer() || expected.is_float(),
        Value::Const(Const::Float(_)) => expected.is_float(),
        Value::Const(Const::Bool(_)) => *expected == Type::Bool,
        Value::Const(Const::Str(_)) => *expected == Type::Str,
        Value::Const(Const::Unit) => *expected == Type::Unit,
        Value::Local(_) => false,
    }
}

fn common_numeric(f: &Function, lhs: &Value, lt: &Type, rhs: &Value, rt: &Type) -> Option<Type> {
    if lt == rt {
        return Some(lt.clone());
    }
    match (lhs, rhs) {
        (Value::Const(Const::Int(_)), _) if rt.is_integer() => Some(rt.clone()),
        (_, Value::Const(Const::Int(_))) if lt.is_integer() => Some(lt.clone()),
        (Value::Const(Const::Float(_)), _) if rt.is_float() => Some(rt.clone()),
        (_, Value::Const(Const::Float(_))) if lt.is_float() => Some(lt.clone()),
        (Value::Const(Const::Int(_)), Value::Const(Const::Int(_))) => Some(Type::Int),
        _ => {
            let _ = f;
            None
        }
    }
}

fn conversion_allowed(from: &Type, to: &Type) -> bool {
    if from == to {
        return true;
    }
    if from.is_numeric() && to.is_numeric() {
        return true;
    }
    if *from == Type::Bool && (to.is_integer() || to.is_float()) {
        return true;
    }
    if from.is_integer() && *to == Type::Bool {
        return true;
    }
    false
}

/// Must-assignment analysis: a local must be assigned on every path to a use.
fn check_definite_assignment(f: &Function, errors: &mut Vec<VerifyError>) {
    let n = f.blocks.len();
    let mut reachable = vec![false; n];
    let mut queue = VecDeque::new();
    reachable[f.entry.index()] = true;
    queue.push_back(f.entry.index());
    while let Some(b) = queue.pop_front() {
        for succ in successors(&f.blocks[b].term) {
            if !reachable[succ.index()] {
                reachable[succ.index()] = true;
                queue.push_back(succ.index());
            }
        }
    }

    let all_locals: BTreeSet<usize> = (0..f.locals.len()).collect();
    let params: BTreeSet<usize> = f.params.iter().map(|p| p.index()).collect();
    let mut in_sets: Vec<BTreeSet<usize>> = (0..n).map(|_| all_locals.clone()).collect();
    in_sets[f.entry.index()] = params.clone();
    let mut out_sets: Vec<BTreeSet<usize>> = (0..n).map(|_| all_locals.clone()).collect();

    // Greatest fixed point of must-assignment.
    loop {
        let mut changed = false;
        for b in 0..n {
            if !reachable[b] {
                continue;
            }
            let mut out = in_sets[b].clone();
            for instr in &f.blocks[b].instrs {
                if let Some(dest) = instr.dest() {
                    out.insert(dest.index());
                }
            }
            if out_sets[b] != out {
                out_sets[b] = out;
                changed = true;
            }
        }
        for b in 0..n {
            if b == f.entry.index() || !reachable[b] {
                continue;
            }
            let preds: Vec<usize> = (0..n)
                .filter(|&p| {
                    reachable[p] && successors(&f.blocks[p].term).iter().any(|s| s.index() == b)
                })
                .collect();
            let mut new_in = if preds.is_empty() {
                all_locals.clone()
            } else {
                out_sets[preds[0]].clone()
            };
            for p in preds.iter().skip(1) {
                new_in = new_in.intersection(&out_sets[*p]).copied().collect();
            }
            if new_in != in_sets[b] {
                in_sets[b] = new_in;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    for (b, block) in f.blocks.iter().enumerate() {
        if !reachable[b] {
            continue;
        }
        let mut assigned = in_sets[b].clone();
        let mut block_error = false;
        for instr in &block.instrs {
            for value in instr.values() {
                if let Value::Local(id) = value {
                    if !assigned.contains(&id.index()) && !block_error {
                        errors.push(err(
                            Some(f.name.clone()),
                            format!("block {b}: local %{} may be used before assignment", id.0),
                        ));
                        block_error = true;
                    }
                }
            }
            if let Some(dest) = instr.dest() {
                assigned.insert(dest.index());
            }
        }
        for value in terminator_values(&block.term) {
            if let Value::Local(id) = value {
                if !assigned.contains(&id.index()) && !block_error {
                    errors.push(err(
                        Some(f.name.clone()),
                        format!("block {b}: local %{} may be used before assignment", id.0),
                    ));
                    block_error = true;
                }
            }
        }
    }
}

fn successors(term: &Terminator) -> Vec<BlockId> {
    match term {
        Terminator::Jump(b) => vec![*b],
        Terminator::Branch {
            then_block,
            else_block,
            ..
        } => vec![*then_block, *else_block],
        Terminator::Return(_) | Terminator::Unreachable => Vec::new(),
    }
}

fn terminator_values(term: &Terminator) -> Vec<&Value> {
    match term {
        Terminator::Jump(_) | Terminator::Unreachable => Vec::new(),
        Terminator::Branch { cond, .. } => vec![cond],
        Terminator::Return(Some(v)) => vec![v],
        Terminator::Return(None) => Vec::new(),
    }
}
