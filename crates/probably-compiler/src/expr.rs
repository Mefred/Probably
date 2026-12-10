//! Expression lowering and coercion.
//!
//! Every operation is given an explicit IR type.  When source types disagree,
//! lowering inserts a concrete conversion or records a costed repair and
//! substitutes a deterministic default.  No AST shape can abort lowering.

use crate::lower::{FuncBuilder, Lowerer, VarInfo};
use crate::sig::{common_type, static_expr_type};
use probably_ir::{
    BinOp as IrBinOp, Const, Instr, LocalId, Terminator, Type, UnOp as IrUnOp, Value,
};
use probably_syntax::{AssignOp, BinOp, Expr, Repair, RepairKind, Span, UnOp};

impl Lowerer {
    fn expr_static_type(&self, fb: &FuncBuilder, expr: &Expr) -> Option<Type> {
        let env = self.type_env(fb);
        static_expr_type(expr, &env, &self.sigs, &self.index)
    }

    fn literal_value(&self, expr: &Expr, expected: Option<&Type>) -> Option<(Value, Type)> {
        match expr {
            Expr::Int(v, _) => {
                if let Some(t) = expected {
                    if t.is_float() {
                        return Some((Value::Const(Const::Float(*v as f64)), t.clone()));
                    }
                    if t.is_integer() {
                        return Some((Value::Const(Const::Int(*v)), t.clone()));
                    }
                }
                Some((Value::Const(Const::Int(*v)), Type::Int))
            }
            Expr::Float(v, _) => {
                let ty = match expected {
                    Some(t) if t.is_float() => t.clone(),
                    _ => Type::Float,
                };
                Some((Value::Const(Const::Float(*v)), ty))
            }
            Expr::Bool(v, _) => Some((Value::Const(Const::Bool(*v)), Type::Bool)),
            Expr::Str(bytes, _) => {
                let text = String::from_utf8_lossy(bytes).into_owned();
                Some((Value::Const(Const::Str(text)), Type::Str))
            }
            Expr::Unit(_) => Some((Value::Const(Const::Unit), Type::Unit)),
            _ => None,
        }
    }

    fn implicit_local(
        &mut self,
        fb: &mut FuncBuilder,
        name: &str,
        ty: Type,
        span: Span,
    ) -> LocalId {
        if let Some(info) = self.lookup_var(fb, name) {
            return info.local;
        }
        let local = self.alloc_local(fb, name.to_string(), ty.clone(), true, Some(span));
        fb.scopes[0].insert(
            name.to_string(),
            VarInfo {
                local,
                ty,
                mutable: true,
            },
        );
        self.repairs.push(Repair::new(
            RepairKind::SynthesizeVariable,
            2,
            format!("unknown name `{name}`; introduced a zero-initialized local"),
            span,
        ));
        local
    }

    pub(crate) fn default_value(&mut self, fb: &mut FuncBuilder, ty: &Type) -> (Value, Type) {
        match ty {
            Type::Unit => (Value::Const(Const::Unit), Type::Unit),
            Type::Bool => (Value::Const(Const::Bool(false)), Type::Bool),
            Type::Float | Type::F32 | Type::F64 => (Value::Const(Const::Float(0.0)), ty.clone()),
            Type::Str => (Value::Const(Const::Str(String::new())), Type::Str),
            Type::Array(inner) => {
                let local = self.temp(fb, ty.clone());
                self.emit(
                    fb,
                    Instr::MakeArray {
                        dest: local,
                        elem_ty: (**inner).clone(),
                        elems: Vec::new(),
                    },
                );
                (Value::Local(local), ty.clone())
            }
            _ => (Value::Const(Const::Int(0)), ty.clone()),
        }
    }

    fn convertible(from: &Type, to: &Type) -> bool {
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
        if from.is_float() && *to == Type::Bool {
            return true;
        }
        false
    }

    /// Convert `value` to `to`, inserting an IR conversion when the runtime
    /// representation differs.  On genuinely incompatible types a repair is
    /// recorded and a default value of the required type is used.
    pub(crate) fn coerce(
        &mut self,
        fb: &mut FuncBuilder,
        value: Value,
        from: Type,
        to: &Type,
        span: Span,
    ) -> (Value, Type) {
        if &from == to {
            return (value, from);
        }
        match &value {
            Value::Const(Const::Int(i)) => {
                if to.is_float() {
                    return (Value::Const(Const::Float(*i as f64)), to.clone());
                }
                if *to == Type::Bool {
                    return (Value::Const(Const::Bool(*i != 0)), Type::Bool);
                }
            }
            Value::Const(Const::Float(x)) if to.is_float() => {
                if matches!(to, Type::F32) {
                    let local = self.temp(fb, to.clone());
                    self.emit(
                        fb,
                        Instr::Convert {
                            dest: local,
                            from: Type::Float,
                            to: to.clone(),
                            value,
                        },
                    );
                    return (Value::Local(local), to.clone());
                }
                return (Value::Const(Const::Float(*x)), to.clone());
            }
            Value::Const(Const::Bool(_)) if to.is_numeric() => {
                let local = self.temp(fb, to.clone());
                self.emit(
                    fb,
                    Instr::Convert {
                        dest: local,
                        from: Type::Bool,
                        to: to.clone(),
                        value,
                    },
                );
                return (Value::Local(local), to.clone());
            }
            _ => {}
        }
        if Self::convertible(&from, to) {
            let local = self.temp(fb, to.clone());
            self.emit(
                fb,
                Instr::Convert {
                    dest: local,
                    from,
                    to: to.clone(),
                    value,
                },
            );
            return (Value::Local(local), to.clone());
        }
        self.repairs.push(Repair::new(
            RepairKind::CoerceType,
            2,
            format!("cannot use `{from}` where `{to}` is required; substituted a default"),
            span,
        ));
        self.default_value(fb, to)
    }

    pub(crate) fn lower_expr(
        &mut self,
        fb: &mut FuncBuilder,
        expr: &Expr,
        expected: Option<&Type>,
        _span: Span,
    ) -> (Value, Type) {
        if let Some((value, ty)) = self.literal_value(expr, expected) {
            return (value, ty);
        }
        match expr {
            Expr::Ident(name, name_span) => {
                if let Some(info) = self.lookup_var(fb, name) {
                    return (Value::Local(info.local), info.ty);
                }
                let ty = expected.cloned().unwrap_or(Type::Int);
                let local = self.implicit_local(fb, name, ty.clone(), *name_span);
                (Value::Local(local), ty)
            }
            Expr::Array(elems, array_span) => {
                let expected_elem = match expected {
                    Some(Type::Array(inner)) => Some((**inner).clone()),
                    _ => None,
                };
                let mut elem_ty = expected_elem.clone();
                if elem_ty.is_none() {
                    for e in elems {
                        if let Some(t) = self.expr_static_type(fb, e) {
                            elem_ty = Some(t);
                            break;
                        }
                    }
                }
                let elem_ty = elem_ty.unwrap_or(Type::Int);
                let elem_ty = if matches!(elem_ty, Type::Array(_)) {
                    self.repairs.push(Repair::new(
                        RepairKind::InferType,
                        2,
                        "nested array literals are not supported; elements defaulted to `int`",
                        *array_span,
                    ));
                    Type::Int
                } else {
                    elem_ty
                };
                let mut values = Vec::with_capacity(elems.len());
                for e in elems {
                    let (v, t) = self.lower_expr(fb, e, Some(&elem_ty), e.span());
                    let (v, _) = self.coerce(fb, v, t, &elem_ty, e.span());
                    values.push(v);
                }
                let array_ty = Type::array(elem_ty.clone());
                let local = self.temp(fb, array_ty.clone());
                self.emit(
                    fb,
                    Instr::MakeArray {
                        dest: local,
                        elem_ty,
                        elems: values,
                    },
                );
                let _ = array_span;
                (Value::Local(local), array_ty)
            }
            Expr::Unary { op, expr, span } => match op {
                UnOp::Not => {
                    let (v, t) = self.lower_expr(fb, expr, Some(&Type::Bool), expr.span());
                    let (v, _) = self.coerce(fb, v, t, &Type::Bool, expr.span());
                    let local = self.temp(fb, Type::Bool);
                    self.emit(
                        fb,
                        Instr::UnOp {
                            dest: local,
                            op: IrUnOp::Not,
                            value: v,
                        },
                    );
                    (Value::Local(local), Type::Bool)
                }
                UnOp::Neg => {
                    let hint = expected.filter(|t| t.is_numeric()).cloned();
                    let (v, t) = self.lower_expr(fb, expr, hint.as_ref(), expr.span());
                    let result_ty = if t.is_numeric() {
                        t.clone()
                    } else {
                        self.repairs.push(Repair::new(
                            RepairKind::CoerceType,
                            2,
                            format!("unary `-` requires a number, found `{t}`"),
                            *span,
                        ));
                        Type::Int
                    };
                    let (v, _) = self.coerce(fb, v, t, &result_ty, *span);
                    let local = self.temp(fb, result_ty.clone());
                    self.emit(
                        fb,
                        Instr::UnOp {
                            dest: local,
                            op: IrUnOp::Neg,
                            value: v,
                        },
                    );
                    (Value::Local(local), result_ty)
                }
            },
            Expr::Binary { op, lhs, rhs, span } => {
                self.lower_binary(fb, *op, lhs, rhs, *span, expected)
            }
            Expr::Assign {
                op,
                target,
                value,
                span,
            } => self.lower_assign(fb, *op, target, value, *span),
            Expr::Call { callee, args, span } => self.lower_call(fb, callee, args, *span, expected),
            Expr::Index { base, index, span } => {
                let (bv, bt) = self.lower_expr(fb, base, None, base.span());
                let (iv, it) = self.lower_expr(fb, index, Some(&Type::Int), index.span());
                let (iv, _) = self.coerce(fb, iv, it, &Type::Int, index.span());
                match bt {
                    Type::Array(inner) => {
                        let local = self.temp(fb, (*inner).clone());
                        self.emit(
                            fb,
                            Instr::Index {
                                dest: local,
                                array: bv,
                                index: iv,
                            },
                        );
                        (Value::Local(local), *inner)
                    }
                    Type::Str => {
                        self.repairs.push(Repair::new(
                            RepairKind::Other,
                            2,
                            "string indexing is not implemented; produced `byte` zero",
                            *span,
                        ));
                        (Value::Const(Const::Int(0)), Type::Byte)
                    }
                    other => {
                        self.repairs.push(Repair::new(
                            RepairKind::CoerceType,
                            2,
                            format!("cannot index `{other}`; produced a default"),
                            *span,
                        ));
                        let ty = expected.cloned().unwrap_or(Type::Int);
                        self.default_value(fb, &ty)
                    }
                }
            }
            Expr::Field {
                base, name, span, ..
            } => {
                let _ = self.lower_expr(fb, base, None, base.span());
                self.repairs.push(Repair::new(
                    RepairKind::Other,
                    1,
                    format!("field access `.{name}` is not implemented; produced a default"),
                    *span,
                ));
                let ty = expected.cloned().unwrap_or(Type::Int);
                self.default_value(fb, &ty)
            }
            Expr::Paren(inner, _) => self.lower_expr(fb, inner, expected, inner.span()),
            Expr::Range { span, .. } => {
                self.repairs.push(Repair::new(
                    RepairKind::Other,
                    2,
                    "a range is not a value; used `0`",
                    *span,
                ));
                (Value::Const(Const::Int(0)), Type::Int)
            }
            Expr::Int(_, _)
            | Expr::Float(_, _)
            | Expr::Bool(_, _)
            | Expr::Str(_, _)
            | Expr::Unit(_) => {
                // Handled by `literal_value`; unreachable in practice.
                (Value::Const(Const::Unit), Type::Unit)
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn lower_binary(
        &mut self,
        fb: &mut FuncBuilder,
        op: BinOp,
        lhs: &Expr,
        rhs: &Expr,
        span: Span,
        expected: Option<&Type>,
    ) -> (Value, Type) {
        if matches!(op, BinOp::And | BinOp::Or) {
            return self.lower_short_circuit(fb, op, lhs, rhs, span);
        }

        let comparison = matches!(
            op,
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge
        );

        if comparison {
            let (lv, lt) = self.lower_expr(fb, lhs, None, lhs.span());
            let (rv, rt) = self.lower_expr(fb, rhs, None, rhs.span());
            let common = common_type(&lt, &rt).unwrap_or_else(|| lt.clone());
            let (lv, _) = self.coerce(fb, lv, lt.clone(), &common, lhs.span());
            let (rv, _) = self.coerce(fb, rv, rt.clone(), &common, rhs.span());
            let ir_op = match op {
                BinOp::Eq => IrBinOp::Eq,
                BinOp::Ne => IrBinOp::Ne,
                BinOp::Lt => IrBinOp::Lt,
                BinOp::Le => IrBinOp::Le,
                BinOp::Gt => IrBinOp::Gt,
                _ => IrBinOp::Ge,
            };
            let local = self.temp(fb, Type::Bool);
            self.emit(
                fb,
                Instr::BinOp {
                    dest: local,
                    op: ir_op,
                    lhs: lv,
                    rhs: rv,
                },
            );
            return (Value::Local(local), Type::Bool);
        }

        let (lv, lt) = self.lower_expr(fb, lhs, None, lhs.span());
        let (rv, rt) = self.lower_expr(fb, rhs, None, rhs.span());

        let ir_op = match op {
            BinOp::Add => IrBinOp::Add,
            BinOp::Sub => IrBinOp::Sub,
            BinOp::Mul => IrBinOp::Mul,
            BinOp::Div => IrBinOp::Div,
            BinOp::Rem => IrBinOp::Rem,
            _ => IrBinOp::Add,
        };

        if op == BinOp::Add && (lt == Type::Str || rt == Type::Str) {
            let (lv, _) = self.coerce(fb, lv, lt, &Type::Str, lhs.span());
            let (rv, _) = self.coerce(fb, rv, rt, &Type::Str, rhs.span());
            let local = self.temp(fb, Type::Str);
            self.emit(
                fb,
                Instr::BinOp {
                    dest: local,
                    op: IrBinOp::Add,
                    lhs: lv,
                    rhs: rv,
                },
            );
            return (Value::Local(local), Type::Str);
        }

        let mut result_ty = match expected {
            Some(t) if t.is_numeric() => Some(t.clone()),
            _ => None,
        };
        if result_ty.is_none() {
            result_ty = common_type(&lt, &rt);
        }
        let result_ty = result_ty.unwrap_or_else(|| {
            self.repairs.push(Repair::new(
                RepairKind::CoerceType,
                2,
                format!("arithmetic operands `{lt}` and `{rt}` are incompatible; used `int`"),
                span,
            ));
            Type::Int
        });
        let (lv, _) = self.coerce(fb, lv, lt, &result_ty, lhs.span());
        let (rv, _) = self.coerce(fb, rv, rt, &result_ty, rhs.span());
        let local = self.temp(fb, result_ty.clone());
        self.emit(
            fb,
            Instr::BinOp {
                dest: local,
                op: ir_op,
                lhs: lv,
                rhs: rv,
            },
        );
        (Value::Local(local), result_ty)
    }

    fn lower_short_circuit(
        &mut self,
        fb: &mut FuncBuilder,
        op: BinOp,
        lhs: &Expr,
        rhs: &Expr,
        span: Span,
    ) -> (Value, Type) {
        let (lv, lt) = self.lower_expr(fb, lhs, Some(&Type::Bool), lhs.span());
        let (lv, _) = self.coerce(fb, lv, lt, &Type::Bool, lhs.span());
        let result = self.temp(fb, Type::Bool);
        let rhs_block = self.new_block(fb);
        let short_block = self.new_block(fb);
        let merge_block = self.new_block(fb);
        self.terminate(
            fb,
            Terminator::Branch {
                cond: lv,
                then_block: rhs_block,
                else_block: short_block,
            },
        );
        // For `and`, the short branch is false; for `or`, it is true.
        self.switch(fb, short_block);
        let short_value = matches!(op, BinOp::Or);
        self.emit_const(fb, result, Const::Bool(short_value));
        self.emit_jump(fb, merge_block);

        self.switch(fb, rhs_block);
        let (rv, rt) = self.lower_expr(fb, rhs, Some(&Type::Bool), rhs.span());
        let (rv, _) = self.coerce(fb, rv, rt, &Type::Bool, rhs.span());
        self.store_value(fb, result, rv);
        self.emit_jump(fb, merge_block);

        self.switch(fb, merge_block);
        let _ = span;
        (Value::Local(result), Type::Bool)
    }

    fn lower_assign(
        &mut self,
        fb: &mut FuncBuilder,
        op: AssignOp,
        target: &Expr,
        value: &Expr,
        span: Span,
    ) -> (Value, Type) {
        match target {
            Expr::Ident(name, name_span) => {
                let existing = self.lookup_var(fb, name);
                let (var, declared_ty, mutable) = match existing {
                    Some(info) => (info.local, info.ty, info.mutable),
                    None => {
                        let hint = self.expr_static_type(fb, value);
                        let ty = hint.unwrap_or(Type::Int);
                        let local = self.implicit_local(fb, name, ty.clone(), *name_span);
                        (local, ty, true)
                    }
                };
                if !mutable {
                    self.repairs.push(Repair::new(
                        RepairKind::Other,
                        1,
                        format!("assignment to immutable `{name}` was accepted"),
                        *name_span,
                    ));
                }
                let (rv, rt) = self.lower_expr(fb, value, Some(&declared_ty), value.span());
                let (rv, _) = self.coerce(fb, rv, rt, &declared_ty, value.span());
                if let Some(bin) = op.binary() {
                    let ir_op = match bin {
                        BinOp::Add => IrBinOp::Add,
                        BinOp::Sub => IrBinOp::Sub,
                        BinOp::Mul => IrBinOp::Mul,
                        BinOp::Div => IrBinOp::Div,
                        BinOp::Rem => IrBinOp::Rem,
                        _ => IrBinOp::Add,
                    };
                    self.emit(
                        fb,
                        Instr::BinOp {
                            dest: var,
                            op: ir_op,
                            lhs: Value::Local(var),
                            rhs: rv,
                        },
                    );
                } else {
                    self.store_value(fb, var, rv);
                }
                let _ = span;
                (Value::Local(var), declared_ty)
            }
            Expr::Index {
                base,
                index,
                span: index_span,
            } => {
                let (bv, bt) = self.lower_expr(fb, base, None, base.span());
                let (iv, it) = self.lower_expr(fb, index, Some(&Type::Int), index.span());
                let (iv, _) = self.coerce(fb, iv, it, &Type::Int, index.span());
                match bt {
                    Type::Array(inner) => {
                        let (rv, rt) = self.lower_expr(fb, value, Some(&inner), value.span());
                        let (rv, _) = self.coerce(fb, rv, rt, &inner, value.span());
                        self.emit(
                            fb,
                            Instr::SetIndex {
                                array: bv,
                                index: iv,
                                value: rv.clone(),
                            },
                        );
                        (rv, *inner)
                    }
                    other => {
                        self.repairs.push(Repair::new(
                            RepairKind::CoerceType,
                            2,
                            format!("cannot assign through `{other}` index; dumped to `print`"),
                            *index_span,
                        ));
                        let (rv, rt) = self.lower_expr(fb, value, None, value.span());
                        if rt.is_printable() {
                            self.emit(fb, Instr::Print { value: rv.clone() });
                        }
                        (rv, rt)
                    }
                }
            }
            other => {
                self.repairs.push(Repair::new(
                    RepairKind::Other,
                    1,
                    "assignment target is not a variable or array element; used `print`",
                    other.span(),
                ));
                let _ = self.lower_expr(fb, other, None, other.span());
                let (rv, rt) = self.lower_expr(fb, value, None, value.span());
                if rt.is_printable() {
                    self.emit(fb, Instr::Print { value: rv.clone() });
                }
                (rv, rt)
            }
        }
    }

    fn lower_call(
        &mut self,
        fb: &mut FuncBuilder,
        callee: &Expr,
        args: &[Expr],
        span: Span,
        expected: Option<&Type>,
    ) -> (Value, Type) {
        if let Expr::Ident(name, name_span) = callee {
            if let Some(result) = self.lower_builtin(fb, name, args, *name_span) {
                return result;
            }
            if let Some(si) = self.sig_index(name) {
                let sig = self.sigs[si].clone();
                let params = sig.param_types();
                let ret = sig.ret.clone().unwrap_or(Type::Unit);
                let mut values = Vec::with_capacity(params.len());
                for (i, param_ty) in params.iter().enumerate() {
                    if let Some(arg) = args.get(i) {
                        let (v, t) = self.lower_expr(fb, arg, Some(param_ty), arg.span());
                        let (v, _) = self.coerce(fb, v, t, param_ty, arg.span());
                        values.push(v);
                    } else {
                        self.repairs.push(Repair::new(
                            RepairKind::InsertExpression,
                            2,
                            format!(
                                "call to `{}` is missing argument {}; inserted a default",
                                sig.name,
                                i + 1
                            ),
                            *name_span,
                        ));
                        let (v, _) = self.default_value(fb, param_ty);
                        values.push(v);
                    }
                }
                if args.len() > params.len() {
                    for extra in &args[params.len()..] {
                        let _ = self.lower_expr(fb, extra, None, extra.span());
                    }
                    self.repairs.push(Repair::new(
                        RepairKind::RemoveToken,
                        2,
                        format!(
                            "call to `{}` has {} extra argument(s); evaluated and discarded",
                            sig.name,
                            args.len() - params.len()
                        ),
                        *name_span,
                    ));
                }
                let id = sig.id.unwrap_or(probably_ir::FuncId(si as u32));
                if ret == Type::Unit {
                    self.emit(
                        fb,
                        Instr::Call {
                            dest: None,
                            func: id,
                            args: values,
                        },
                    );
                    let (v, t) = self.default_value(fb, &Type::Unit);
                    (v, t)
                } else {
                    let dest = self.temp(fb, ret.clone());
                    self.emit(
                        fb,
                        Instr::Call {
                            dest: Some(dest),
                            func: id,
                            args: values,
                        },
                    );
                    (Value::Local(dest), ret)
                }
            } else {
                self.repairs.push(Repair::new(
                    RepairKind::CorrectIdentifier,
                    2,
                    format!("unknown function `{name}`; call replaced with a default value"),
                    *name_span,
                ));
                for arg in args {
                    let _ = self.lower_expr(fb, arg, None, arg.span());
                }
                let ty = expected.cloned().unwrap_or(Type::Unit);
                let _ = span;
                self.default_value(fb, &ty)
            }
        } else {
            self.repairs.push(Repair::new(
                RepairKind::Other,
                1,
                "indirect calls are not implemented; expression replaced with a default",
                span,
            ));
            let _ = self.lower_expr(fb, callee, None, callee.span());
            for arg in args {
                let _ = self.lower_expr(fb, arg, None, arg.span());
            }
            let ty = expected.cloned().unwrap_or(Type::Unit);
            self.default_value(fb, &ty)
        }
    }

    fn lower_builtin(
        &mut self,
        fb: &mut FuncBuilder,
        name: &str,
        args: &[Expr],
        span: Span,
    ) -> Option<(Value, Type)> {
        match name {
            "print" => {
                if args.is_empty() {
                    self.emit(
                        fb,
                        Instr::Print {
                            value: Value::Const(Const::Str(String::new())),
                        },
                    );
                }
                for arg in args {
                    let (v, t) = self.lower_expr(fb, arg, None, arg.span());
                    if t.is_printable() {
                        self.emit(fb, Instr::Print { value: v });
                    } else {
                        self.repairs.push(Repair::new(
                            RepairKind::CoerceType,
                            1,
                            format!("value of type `{t}` is not printable; skipped"),
                            arg.span(),
                        ));
                    }
                }
                Some((Value::Const(Const::Unit), Type::Unit))
            }
            "len" => {
                let arg = args.first()?;
                let (v, t) = self.lower_expr(fb, arg, None, arg.span());
                if !matches!(t, Type::Array(_) | Type::Str) {
                    self.repairs.push(Repair::new(
                        RepairKind::CoerceType,
                        2,
                        format!("`len` requires an array or string, found `{t}`; used `0`"),
                        arg.span(),
                    ));
                    return Some((Value::Const(Const::Int(0)), Type::Int));
                }
                let dest = self.temp(fb, Type::Int);
                self.emit(fb, Instr::Len { dest, value: v });
                Some((Value::Local(dest), Type::Int))
            }
            "sqrt" => {
                let arg = args.first()?;
                let (v, t) = self.lower_expr(fb, arg, Some(&Type::Float), arg.span());
                let (v, _) = self.coerce(fb, v, t, &Type::Float, arg.span());
                let dest = self.temp(fb, Type::Float);
                self.emit(
                    fb,
                    Instr::UnOp {
                        dest,
                        op: IrUnOp::Sqrt,
                        value: v,
                    },
                );
                Some((Value::Local(dest), Type::Float))
            }
            "abs" => {
                let arg = args.first()?;
                let (v, t) = self.lower_expr(fb, arg, None, arg.span());
                if !t.is_numeric() {
                    self.repairs.push(Repair::new(
                        RepairKind::CoerceType,
                        2,
                        format!("`abs` requires a numeric value, found `{t}`; used `int`"),
                        arg.span(),
                    ));
                    return Some((Value::Const(Const::Int(0)), Type::Int));
                }
                let dest = self.temp(fb, t.clone());
                self.emit(
                    fb,
                    Instr::UnOp {
                        dest,
                        op: IrUnOp::Abs,
                        value: v,
                    },
                );
                Some((Value::Local(dest), t))
            }
            "min" | "max" => {
                let lhs = args.first()?;
                let rhs = args.get(1)?;
                let (lv, lt) = self.lower_expr(fb, lhs, None, lhs.span());
                let (rv, rt) = self.lower_expr(fb, rhs, None, rhs.span());
                let common = common_type(&lt, &rt).unwrap_or(Type::Int);
                let (lv, _) = self.coerce(fb, lv, lt, &common, lhs.span());
                let (rv, _) = self.coerce(fb, rv, rt, &common, rhs.span());
                let dest = self.temp(fb, common.clone());
                self.emit(
                    fb,
                    Instr::BinOp {
                        dest,
                        op: if name == "min" {
                            IrBinOp::Min
                        } else {
                            IrBinOp::Max
                        },
                        lhs: lv,
                        rhs: rv,
                    },
                );
                Some((Value::Local(dest), common))
            }
            "int" | "float" | "bool" | "byte" => {
                let target = match name {
                    "int" => Type::Int,
                    "float" => Type::Float,
                    "bool" => Type::Bool,
                    _ => Type::Byte,
                };
                let arg = match args.first() {
                    Some(arg) => arg,
                    None => return Some((Value::Const(Const::Int(0)), target)),
                };
                let (v, t) = self.lower_expr(fb, arg, Some(&target), arg.span());
                let (v, t2) = self.coerce(fb, v, t, &target, arg.span());
                Some((v, t2))
            }
            "str" => {
                let arg = args.first()?;
                let (v, t) = self.lower_expr(fb, arg, Some(&Type::Str), arg.span());
                if t == Type::Str {
                    return Some((v, Type::Str));
                }
                self.repairs.push(Repair::new(
                    RepairKind::Other,
                    2,
                    format!("`str` conversion from `{t}` is not implemented; used `\"\"`"),
                    arg.span(),
                ));
                Some((Value::Const(Const::Str(String::new())), Type::Str))
            }
            _ => {
                let _ = span;
                None
            }
        }
    }
}
