//! Stable textual IR representation used for debugging and tests.

use crate::ir::*;
use crate::types::Type;

pub fn print_module(module: &Module) -> String {
    let mut out = String::new();
    out.push_str("module probably {\n");
    if let Some(p) = &module.provenance {
        out.push_str(&format!("  // provenance: {p}\n"));
    }
    out.push_str(&format!("  entry @{}\n", module.entry_function().name));
    for f in &module.functions {
        out.push('\n');
        if let Some(p) = &f.provenance {
            if let Some(file) = &p.file {
                out.push_str(&format!("  // file: {file}\n"));
            }
            if let Some(note) = &p.note {
                out.push_str(&format!("  // note: {note}\n"));
            }
        }
        out.push_str("  fn @");
        out.push_str(&f.name);
        out.push('(');
        for (i, p) in f.params.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            out.push_str(&format!("{}: {}", local_name(f, *p), local_type(f, *p)));
        }
        out.push(')');
        if f.ret != Type::Unit {
            out.push_str(&format!(" -> {}", f.ret));
        }
        out.push_str(" {\n");
        for (i, local) in f.locals.iter().enumerate() {
            out.push_str(&format!(
                "    local %{}: {}{}  // {}",
                i,
                local.ty,
                if local.mutable { " mut" } else { "" },
                local.name
            ));
            if let Some(span) = local.span {
                out.push_str(&format!(" @{}", span.location()));
            }
            out.push('\n');
        }
        for (bi, block) in f.blocks.iter().enumerate() {
            out.push_str(&format!("    block b{bi}:\n"));
            for instr in &block.instrs {
                out.push_str("      ");
                print_instr(f, instr, &mut out);
                out.push('\n');
            }
            out.push_str("      ");
            print_term(f, &block.term, &mut out);
            out.push('\n');
        }
        out.push_str("  }\n");
    }
    out.push_str("}\n");
    out
}

fn local_name(f: &Function, id: LocalId) -> String {
    f.local(id)
        .map(|l| l.name.clone())
        .unwrap_or_else(|| format!("%{}", id.0))
}

fn local_type(f: &Function, id: LocalId) -> String {
    f.local_type(id).cloned().unwrap_or(Type::Unit).name()
}

fn value(f: &Function, v: &Value) -> String {
    match v {
        Value::Local(id) => format!("{}%{}", local_name(f, *id), id.0),
        Value::Const(c) => match c {
            Const::Unit => "()".to_string(),
            Const::Bool(b) => b.to_string(),
            Const::Int(i) => i.to_string(),
            Const::Float(x) => format!("{x:?}"),
            Const::Str(s) => format!("{s:?}"),
        },
    }
}

fn print_instr(f: &Function, instr: &Instr, out: &mut String) {
    match instr {
        Instr::Const { dest, value: c } => {
            out.push_str(&format!(
                "const %{} = {}",
                dest.0,
                value(f, &Value::Const(c.clone()))
            ));
        }
        Instr::Copy { dest, src } => {
            out.push_str(&format!("copy %{} = {}", dest.0, value(f, src)));
        }
        Instr::BinOp { dest, op, lhs, rhs } => {
            out.push_str(&format!(
                "%{} = {} {}, {}",
                dest.0,
                op.text(),
                value(f, lhs),
                value(f, rhs)
            ));
        }
        Instr::UnOp { dest, op, value: v } => {
            let opname = match op {
                UnOp::Neg => "neg",
                UnOp::Not => "not",
                UnOp::Sqrt => "sqrt",
                UnOp::Abs => "abs",
            };
            out.push_str(&format!("%{} = {} {}", dest.0, opname, value(f, v)));
        }
        Instr::Convert {
            dest,
            from,
            to,
            value: v,
        } => {
            out.push_str(&format!(
                "%{} = convert {} -> {} {}",
                dest.0,
                from,
                to,
                value(f, v)
            ));
        }
        Instr::Call { dest, func, args } => {
            if let Some(d) = dest {
                out.push_str(&format!("%{} = ", d.0));
            }
            out.push_str(&format!("call @{}(", func.0));
            for (i, a) in args.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                out.push_str(&value(f, a));
            }
            out.push(')');
        }
        Instr::Print { value: v } => {
            out.push_str(&format!("print {}", value(f, v)));
        }
        Instr::MakeArray {
            dest,
            elem_ty,
            elems,
        } => {
            out.push_str(&format!("%{} = array {}[", dest.0, elem_ty));
            for (i, e) in elems.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                out.push_str(&value(f, e));
            }
            out.push(']');
        }
        Instr::Index { dest, array, index } => {
            out.push_str(&format!(
                "%{} = index {}[{}]",
                dest.0,
                value(f, array),
                value(f, index)
            ));
        }
        Instr::SetIndex {
            array,
            index,
            value: v,
        } => {
            out.push_str(&format!(
                "set {}[{}] = {}",
                value(f, array),
                value(f, index),
                value(f, v)
            ));
        }
        Instr::Len { dest, value: v } => {
            out.push_str(&format!("%{} = len {}", dest.0, value(f, v)));
        }
    }
}

fn print_term(f: &Function, term: &Terminator, out: &mut String) {
    match term {
        Terminator::Jump(b) => out.push_str(&format!("jump b{}", b.0)),
        Terminator::Branch {
            cond,
            then_block,
            else_block,
        } => out.push_str(&format!(
            "branch {} ? b{} : b{}",
            value(f, cond),
            then_block.0,
            else_block.0
        )),
        Terminator::Return(Some(v)) => {
            out.push_str(&format!("return {}", value(f, v)));
        }
        Terminator::Return(None) => out.push_str("return"),
        Terminator::Unreachable => out.push_str("unreachable"),
    }
}
