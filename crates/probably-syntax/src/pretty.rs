//! Canonical source reconstruction.
//!
//! This printer is used for `--emit-source` and for explaining synthesized
//! interpretations.  It always emits valid canonical Probably.

use crate::ast::*;

pub fn pretty_program(program: &Program) -> String {
    pretty_program_with_files(program, false)
}

pub fn pretty_program_with_files(program: &Program, file_comments: bool) -> String {
    let mut out = String::new();
    let mut last_file: Option<&str> = None;
    for (i, item) in program.items.iter().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        if file_comments {
            let file = item.file();
            if file != last_file {
                if let Some(file) = file {
                    out.push_str(&format!("// file: {file}\n"));
                }
                last_file = file;
            }
        }
        match item {
            Item::Function(f) => pretty_function(f, &mut out, 0),
            Item::Struct(s) => pretty_struct(s, &mut out),
            Item::Impl(im) => pretty_impl(im, &mut out),
        }
        out.push('\n');
    }
    out
}

fn pretty_function(f: &FunctionDecl, out: &mut String, indent: usize) {
    pad(out, indent);
    out.push_str("fn ");
    out.push_str(&f.name);
    out.push('(');
    for (i, p) in f.params.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        out.push_str(&p.name);
        if let Some(ty) = &p.ty {
            out.push_str(": ");
            out.push_str(&ty.name());
        }
    }
    out.push(')');
    if let Some(ret) = &f.ret {
        out.push_str(" -> ");
        out.push_str(&ret.name());
    }
    out.push_str(" {\n");
    pretty_block_contents(&f.body, out, indent + 1);
    pad(out, indent);
    out.push_str("}\n");
}

fn pretty_struct(s: &StructDecl, out: &mut String) {
    out.push_str("struct ");
    out.push_str(&s.name);
    out.push_str(" {\n");
    for (name, ty, _) in &s.fields {
        out.push_str("    ");
        out.push_str(name);
        if let Some(ty) = ty {
            out.push_str(": ");
            out.push_str(&ty.name());
        }
        out.push('\n');
    }
    out.push_str("}\n");
}

fn pretty_impl(im: &ImplDecl, out: &mut String) {
    out.push_str("impl ");
    out.push_str(&im.target);
    out.push_str(" {\n");
    for method in &im.methods {
        pretty_function(method, out, 1);
        out.push('\n');
    }
    out.push_str("}\n");
}

fn pretty_block(block: &Block, out: &mut String, indent: usize) {
    out.push_str("{\n");
    pretty_block_contents(block, out, indent + 1);
    pad(out, indent);
    out.push('}');
}

fn pretty_block_contents(block: &Block, out: &mut String, indent: usize) {
    for stmt in &block.stmts {
        pretty_stmt(stmt, out, indent);
        out.push('\n');
    }
    if let Some(tail) = &block.tail {
        pad(out, indent);
        out.push_str(&pretty_expr(tail));
        out.push('\n');
    }
}

fn pretty_stmt(stmt: &Stmt, out: &mut String, indent: usize) {
    pad(out, indent);
    match stmt {
        Stmt::Let {
            mutable,
            name,
            ty,
            value,
            ..
        } => {
            out.push_str("let ");
            if *mutable {
                out.push_str("mut ");
            }
            out.push_str(name);
            if let Some(ty) = ty {
                out.push_str(": ");
                out.push_str(&ty.name());
            }
            if let Some(value) = value {
                out.push_str(" = ");
                out.push_str(&pretty_expr(value));
            }
        }
        Stmt::Expr { expr, .. } => out.push_str(&pretty_expr(expr)),
        Stmt::Return { value, .. } => {
            out.push_str("return");
            if let Some(value) = value {
                out.push(' ');
                out.push_str(&pretty_expr(value));
            }
        }
        Stmt::If(if_stmt) => pretty_if(if_stmt, out, indent),
        Stmt::For {
            var, iter, body, ..
        } => {
            out.push_str("for ");
            out.push_str(var);
            out.push_str(" in ");
            out.push_str(&pretty_expr(iter));
            out.push(' ');
            pretty_block(body, out, indent);
        }
        Stmt::While { cond, body, .. } => {
            out.push_str("while ");
            out.push_str(&pretty_expr(cond));
            out.push(' ');
            pretty_block(body, out, indent);
        }
        Stmt::Break(_) => out.push_str("break"),
        Stmt::Continue(_) => out.push_str("continue"),
        Stmt::Block(block) => pretty_block(block, out, indent),
        Stmt::Empty(_) => {}
    }
}

fn pretty_if(if_stmt: &IfStmt, out: &mut String, indent: usize) {
    out.push_str("if ");
    out.push_str(&pretty_expr(&if_stmt.cond));
    out.push(' ');
    pretty_block(&if_stmt.then_block, out, indent);
    if let Some(else_branch) = &if_stmt.else_branch {
        out.push_str(" else ");
        match else_branch {
            ElseBranch::If(nested) => pretty_if(nested, out, indent),
            ElseBranch::Block(block) => pretty_block(block, out, indent),
        }
    }
}

pub fn pretty_expr(expr: &Expr) -> String {
    let mut out = String::new();
    pretty_expr_prec(expr, 0, &mut out);
    out
}

fn expr_prec(expr: &Expr) -> u8 {
    match expr {
        Expr::Assign { .. } => 1,
        Expr::Range { .. } => 2,
        Expr::Binary { op, .. } => match op {
            BinOp::Or => 3,
            BinOp::And => 4,
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => 5,
            BinOp::Add | BinOp::Sub => 6,
            BinOp::Mul | BinOp::Div | BinOp::Rem => 7,
        },
        Expr::Unary { .. } => 8,
        Expr::Call { .. } | Expr::Index { .. } | Expr::Field { .. } => 9,
        _ => 10,
    }
}

fn pretty_expr_prec(expr: &Expr, parent: u8, out: &mut String) {
    let prec = expr_prec(expr);
    let wrap = prec < parent;
    if wrap {
        out.push('(');
    }
    match expr {
        Expr::Int(v, _) => out.push_str(&v.to_string()),
        Expr::Float(v, _) => {
            if v.is_finite() && v.fract() == 0.0 {
                out.push_str(&format!("{v:.1}"));
            } else {
                out.push_str(&format!("{v}"));
            }
        }
        Expr::Bool(v, _) => out.push_str(if *v { "true" } else { "false" }),
        Expr::Str(bytes, _) => pretty_string(bytes, out),
        Expr::Unit(_) => out.push_str("()"),
        Expr::Ident(name, _) => out.push_str(name),
        Expr::Array(elems, _) => {
            out.push('[');
            for (i, e) in elems.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                pretty_expr_prec(e, 0, out);
            }
            out.push(']');
        }
        Expr::Unary { op, expr, .. } => {
            out.push_str(match op {
                UnOp::Neg => "-",
                UnOp::Not => "!",
            });
            pretty_expr_prec(expr, prec, out);
        }
        Expr::Binary { op, lhs, rhs, .. } => {
            pretty_expr_prec(lhs, prec, out);
            out.push(' ');
            out.push_str(op.text());
            out.push(' ');
            pretty_expr_prec(rhs, prec + 1, out);
        }
        Expr::Assign {
            op, target, value, ..
        } => {
            pretty_expr_prec(target, 2, out);
            out.push(' ');
            out.push_str(op.text());
            out.push(' ');
            pretty_expr_prec(value, 1, out);
        }
        Expr::Call { callee, args, .. } => {
            pretty_expr_prec(callee, 9, out);
            out.push('(');
            for (i, arg) in args.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                pretty_expr_prec(arg, 0, out);
            }
            out.push(')');
        }
        Expr::Index { base, index, .. } => {
            pretty_expr_prec(base, 9, out);
            out.push('[');
            pretty_expr_prec(index, 0, out);
            out.push(']');
        }
        Expr::Field { base, name, .. } => {
            pretty_expr_prec(base, 9, out);
            out.push('.');
            out.push_str(name);
        }
        Expr::Paren(inner, _) => {
            out.push('(');
            pretty_expr_prec(inner, 0, out);
            out.push(')');
        }
        Expr::Range { start, end, .. } => {
            if let Some(start) = start {
                pretty_expr_prec(start, prec, out);
            }
            out.push_str("..");
            if let Some(end) = end {
                pretty_expr_prec(end, prec + 1, out);
            }
        }
    }
    if wrap {
        out.push(')');
    }
}

fn pretty_string(bytes: &[u8], out: &mut String) {
    out.push('"');
    for &b in bytes {
        match b {
            b'\n' => out.push_str("\\n"),
            b'\r' => out.push_str("\\r"),
            b'\t' => out.push_str("\\t"),
            b'\\' => out.push_str("\\\\"),
            b'"' => out.push_str("\\\""),
            0x20..=0x7e => out.push(b as char),
            _ => out.push_str(&format!("\\x{b:02x}")),
        }
    }
    out.push('"');
}

fn pad(out: &mut String, indent: usize) {
    for _ in 0..indent {
        out.push_str("    ");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::parse;

    #[test]
    fn round_trip_hello() {
        let src = br#"fn main() {
    let name = "Probably"
    let mut count = 0
    for i in 0..10 {
        count += i
    }
    print(name)
    print(count)
}
"#;
        let out = parse(src);
        let text = pretty_program(&out.program);
        assert!(text.contains("fn main() {"));
        assert!(text.contains("for i in 0..10 {"));
        // Reparse the reconstruction and verify it is structurally similar.
        let again = parse(text.as_bytes());
        assert!(again.program.functions().any(|f| f.name == "main"));
    }
}
