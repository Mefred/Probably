//! Bounded, deterministic IR interpreter.
//!
//! The interpreter is the reference semantics for Probably IR.  It is used for
//! tests, `--run`, and (at higher inference levels) for evaluating competing
//! structural interpretations under strict resource limits.

use crate::ir::*;
use crate::types::Type;
use crate::verify::verify;
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::fmt;
use std::rc::Rc;

#[derive(Clone, Debug)]
pub struct ExecLimits {
    pub max_steps: u64,
    pub max_output_bytes: usize,
    pub max_call_depth: usize,
    pub max_array_len: usize,
}

impl Default for ExecLimits {
    fn default() -> Self {
        Self {
            max_steps: 10_000_000,
            max_output_bytes: 1_048_576,
            max_call_depth: 64,
            max_array_len: 1_000_000,
        }
    }
}

impl ExecLimits {
    pub fn tiny() -> Self {
        Self {
            max_steps: 50_000,
            max_output_bytes: 16_384,
            max_call_depth: 32,
            max_array_len: 65_536,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RuntimeError {
    VerificationFailed(String),
    StepLimit,
    OutputLimit,
    CallDepthLimit,
    ArrayLimit,
    Bounds { index: i64, len: usize },
    DivisionByZero,
    InvalidModule(String),
    Internal(String),
}

impl fmt::Display for RuntimeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RuntimeError::VerificationFailed(m) => write!(f, "IR verification failed: {m}"),
            RuntimeError::StepLimit => f.write_str("execution step limit exceeded"),
            RuntimeError::OutputLimit => f.write_str("output byte limit exceeded"),
            RuntimeError::CallDepthLimit => f.write_str("call depth limit exceeded"),
            RuntimeError::ArrayLimit => f.write_str("array length limit exceeded"),
            RuntimeError::Bounds { index, len } => {
                write!(f, "array index {index} out of bounds for length {len}")
            }
            RuntimeError::DivisionByZero => f.write_str("division by zero"),
            RuntimeError::InvalidModule(m) => write!(f, "invalid module: {m}"),
            RuntimeError::Internal(m) => write!(f, "interpreter internal error: {m}"),
        }
    }
}

impl std::error::Error for RuntimeError {}

#[derive(Clone, Debug)]
struct ArrayValue {
    elem_ty: Type,
    data: Vec<RtValue>,
}

#[derive(Clone, Debug)]
enum RtValue {
    Unit,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    Array(Rc<RefCell<ArrayValue>>),
}

impl RtValue {
    fn default_for(ty: &Type) -> RtValue {
        match ty {
            Type::Unit => RtValue::Unit,
            Type::Bool => RtValue::Bool(false),
            Type::Int
            | Type::Byte
            | Type::I8
            | Type::I16
            | Type::I32
            | Type::I64
            | Type::U8
            | Type::U16
            | Type::U32
            | Type::U64 => RtValue::Int(0),
            Type::Float | Type::F32 | Type::F64 => RtValue::Float(0.0),
            Type::Str => RtValue::Str(String::new()),
            Type::Array(inner) => RtValue::Array(Rc::new(RefCell::new(ArrayValue {
                elem_ty: (**inner).clone(),
                data: Vec::new(),
            }))),
        }
    }
}

#[derive(Clone, Debug)]
pub struct RunOutput {
    pub output: String,
    pub steps: u64,
    pub functions_called: BTreeSet<String>,
    pub error: Option<RuntimeError>,
}

impl RunOutput {
    pub fn succeeded(&self) -> bool {
        self.error.is_none()
    }
}

pub fn run(module: &Module, limits: &ExecLimits) -> RunOutput {
    if let Err(errors) = verify(module) {
        let message = errors
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("; ");
        return RunOutput {
            output: String::new(),
            steps: 0,
            functions_called: BTreeSet::new(),
            error: Some(RuntimeError::VerificationFailed(message)),
        };
    }
    let mut interp = Interpreter {
        module,
        limits: limits.clone(),
        output: String::new(),
        steps: 0,
        depth: 0,
        functions_called: BTreeSet::new(),
    };
    let error = interp.call(module.entry, Vec::new()).err();
    RunOutput {
        output: interp.output,
        steps: interp.steps,
        functions_called: interp.functions_called,
        error,
    }
}

struct Interpreter<'a> {
    module: &'a Module,
    limits: ExecLimits,
    output: String,
    steps: u64,
    depth: usize,
    functions_called: BTreeSet<String>,
}

struct Frame {
    locals: Vec<RtValue>,
}

impl<'a> Interpreter<'a> {
    fn tick(&mut self) -> Result<(), RuntimeError> {
        self.steps += 1;
        if self.steps > self.limits.max_steps {
            return Err(RuntimeError::StepLimit);
        }
        Ok(())
    }

    fn emit(&mut self, text: &str) -> Result<(), RuntimeError> {
        if self.output.len().saturating_add(text.len()) > self.limits.max_output_bytes {
            return Err(RuntimeError::OutputLimit);
        }
        self.output.push_str(text);
        Ok(())
    }

    fn call(&mut self, id: FuncId, args: Vec<RtValue>) -> Result<RtValue, RuntimeError> {
        if self.depth >= self.limits.max_call_depth {
            return Err(RuntimeError::CallDepthLimit);
        }
        let func = self
            .module
            .function(id)
            .ok_or_else(|| RuntimeError::InvalidModule("call target out of range".into()))?
            .clone();
        if args.len() != func.params.len() {
            return Err(RuntimeError::InvalidModule(format!(
                "function `{}` expected {} arguments, got {}",
                func.name,
                func.params.len(),
                args.len()
            )));
        }
        self.functions_called.insert(func.name.clone());
        self.depth += 1;
        let mut frame = Frame {
            locals: func
                .locals
                .iter()
                .map(|l| RtValue::default_for(&l.ty))
                .collect(),
        };
        for (param, arg) in func.params.iter().zip(args) {
            frame.locals[param.index()] = arg;
        }
        let result = self.run_frame(&func, &mut frame);
        self.depth -= 1;
        result
    }

    fn run_frame(&mut self, func: &Function, frame: &mut Frame) -> Result<RtValue, RuntimeError> {
        let mut block = func.entry;
        let mut pc = 0usize;
        loop {
            self.tick()?;
            let Some(blk) = func.blocks.get(block.index()) else {
                return Err(RuntimeError::InvalidModule("block out of range".into()));
            };
            if pc < blk.instrs.len() {
                let instr = blk.instrs[pc].clone();
                pc += 1;
                self.exec_instr(func, frame, &instr)?;
                continue;
            }
            let term = blk.term.clone();
            match term {
                Terminator::Jump(target) => {
                    block = target;
                    pc = 0;
                }
                Terminator::Branch {
                    cond,
                    then_block,
                    else_block,
                } => {
                    let c = self.eval(func, frame, &cond)?;
                    match c {
                        RtValue::Bool(true) => block = then_block,
                        RtValue::Bool(false) => block = else_block,
                        other => {
                            return Err(RuntimeError::InvalidModule(format!(
                                "branch condition evaluated to {other:?}"
                            )))
                        }
                    }
                    pc = 0;
                }
                Terminator::Return(value) => {
                    return match value {
                        Some(v) => self.eval(func, frame, &v),
                        None => Ok(RtValue::Unit),
                    };
                }
                Terminator::Unreachable => {
                    return Err(RuntimeError::Internal(
                        "control reached an unreachable block".into(),
                    ));
                }
            }
        }
    }

    fn exec_instr(
        &mut self,
        func: &Function,
        frame: &mut Frame,
        instr: &Instr,
    ) -> Result<(), RuntimeError> {
        match instr {
            Instr::Const { dest, value } => {
                let dest_ty = local_ty(func, *dest);
                let v = match value {
                    Const::Unit => RtValue::Unit,
                    Const::Bool(b) => RtValue::Bool(*b),
                    Const::Int(i) => RtValue::Int(normalize_int(&dest_ty, *i)),
                    Const::Float(f) => RtValue::Float(normalize_float(&dest_ty, *f)),
                    Const::Str(s) => RtValue::Str(s.clone()),
                };
                frame.locals[dest.index()] = v;
            }
            Instr::Copy { dest, src } => {
                let v = self.eval(func, frame, src)?;
                frame.locals[dest.index()] = v;
            }
            Instr::BinOp { dest, op, lhs, rhs } => {
                let l = self.eval(func, frame, lhs)?;
                let r = self.eval(func, frame, rhs)?;
                let dest_ty = local_ty(func, *dest);
                let v = eval_binop(*op, &dest_ty, l, r)?;
                frame.locals[dest.index()] = v;
            }
            Instr::UnOp { dest, op, value } => {
                let v = self.eval(func, frame, value)?;
                let dest_ty = local_ty(func, *dest);
                let out = eval_unop(*op, &dest_ty, v)?;
                frame.locals[dest.index()] = out;
            }
            Instr::Convert {
                dest,
                from,
                to,
                value,
            } => {
                let v = self.eval(func, frame, value)?;
                let out = eval_convert(from, to, v)?;
                frame.locals[dest.index()] = out;
            }
            Instr::Call {
                dest,
                func: callee,
                args,
            } => {
                let mut values = Vec::with_capacity(args.len());
                for arg in args {
                    values.push(self.eval(func, frame, arg)?);
                }
                let result = self.call(*callee, values)?;
                if let Some(dest) = dest {
                    frame.locals[dest.index()] = result;
                }
            }
            Instr::Print { value } => {
                let v = self.eval(func, frame, value)?;
                let ty = value.ty(func).unwrap_or(Type::Unit);
                let mut text = String::new();
                format_value(&ty, &v, &mut text);
                text.push('\n');
                self.emit(&text)?;
            }
            Instr::MakeArray {
                dest,
                elem_ty,
                elems,
            } => {
                if elems.len() > self.limits.max_array_len {
                    return Err(RuntimeError::ArrayLimit);
                }
                let mut data = Vec::with_capacity(elems.len());
                for elem in elems {
                    data.push(self.eval(func, frame, elem)?);
                }
                frame.locals[dest.index()] = RtValue::Array(Rc::new(RefCell::new(ArrayValue {
                    elem_ty: elem_ty.clone(),
                    data,
                })));
            }
            Instr::Index { dest, array, index } => {
                let a = self.eval(func, frame, array)?;
                let i = self.eval(func, frame, index)?;
                let (idx, len) = match i {
                    RtValue::Int(i) => (i, array_len(&a)?),
                    _ => {
                        return Err(RuntimeError::InvalidModule(
                            "index is not an integer".into(),
                        ))
                    }
                };
                if idx < 0 || idx as usize >= len {
                    return Err(RuntimeError::Bounds { index: idx, len });
                }
                let value = match &a {
                    RtValue::Array(arr) => arr.borrow().data[idx as usize].clone(),
                    _ => {
                        return Err(RuntimeError::InvalidModule(
                            "indexed value is not an array".into(),
                        ))
                    }
                };
                frame.locals[dest.index()] = value;
            }
            Instr::SetIndex {
                array,
                index,
                value,
            } => {
                let a = self.eval(func, frame, array)?;
                let i = self.eval(func, frame, index)?;
                let v = self.eval(func, frame, value)?;
                let (idx, len) = match i {
                    RtValue::Int(i) => (i, array_len(&a)?),
                    _ => {
                        return Err(RuntimeError::InvalidModule(
                            "index is not an integer".into(),
                        ))
                    }
                };
                if idx < 0 || idx as usize >= len {
                    return Err(RuntimeError::Bounds { index: idx, len });
                }
                match &a {
                    RtValue::Array(arr) => {
                        arr.borrow_mut().data[idx as usize] = v;
                    }
                    _ => {
                        return Err(RuntimeError::InvalidModule(
                            "indexed value is not an array".into(),
                        ))
                    }
                }
            }
            Instr::Len { dest, value } => {
                let v = self.eval(func, frame, value)?;
                let n = match v {
                    RtValue::Array(arr) => arr.borrow().data.len(),
                    RtValue::Str(s) => s.len(),
                    _ => {
                        return Err(RuntimeError::InvalidModule(
                            "len on unsupported value".into(),
                        ))
                    }
                };
                frame.locals[dest.index()] = RtValue::Int(n as i64);
            }
        }
        Ok(())
    }

    fn eval(
        &mut self,
        _func: &Function,
        frame: &Frame,
        value: &Value,
    ) -> Result<RtValue, RuntimeError> {
        match value {
            Value::Local(id) => frame
                .locals
                .get(id.index())
                .cloned()
                .ok_or_else(|| RuntimeError::InvalidModule("local out of range".into())),
            Value::Const(c) => Ok(match c {
                Const::Unit => RtValue::Unit,
                Const::Bool(b) => RtValue::Bool(*b),
                Const::Int(i) => RtValue::Int(*i),
                Const::Float(f) => RtValue::Float(*f),
                Const::Str(s) => RtValue::Str(s.clone()),
            }),
        }
    }
}

fn local_ty(func: &Function, id: LocalId) -> Type {
    func.local_type(id).cloned().unwrap_or(Type::Unit)
}

fn array_len(v: &RtValue) -> Result<usize, RuntimeError> {
    match v {
        RtValue::Array(arr) => Ok(arr.borrow().data.len()),
        _ => Err(RuntimeError::InvalidModule("value is not an array".into())),
    }
}

fn normalize_int(ty: &Type, v: i64) -> i64 {
    match ty {
        Type::I8 => (v as i8) as i64,
        Type::I16 => (v as i16) as i64,
        Type::I32 => (v as i32) as i64,
        Type::U8 | Type::Byte => (v as u8) as i64,
        Type::U16 => (v as u16) as i64,
        Type::U32 => (v as u32) as i64,
        Type::Int | Type::I64 | Type::U64 => v,
        _ => v,
    }
}

fn normalize_float(ty: &Type, v: f64) -> f64 {
    if matches!(ty, Type::F32) {
        (v as f32) as f64
    } else {
        v
    }
}

fn eval_binop(op: BinOp, dest_ty: &Type, l: RtValue, r: RtValue) -> Result<RtValue, RuntimeError> {
    match (&l, &r) {
        (RtValue::Str(a), RtValue::Str(b)) => {
            if op == BinOp::Add {
                return Ok(RtValue::Str(format!("{a}{b}")));
            }
            let ord = a.cmp(b);
            Ok(RtValue::Bool(match op {
                BinOp::Eq => ord.is_eq(),
                BinOp::Ne => ord.is_ne(),
                BinOp::Lt => ord.is_lt(),
                BinOp::Le => ord.is_le(),
                BinOp::Gt => ord.is_gt(),
                BinOp::Ge => ord.is_ge(),
                _ => {
                    return Err(RuntimeError::InvalidModule(
                        "unsupported string operation".into(),
                    ))
                }
            }))
        }
        (RtValue::Bool(a), RtValue::Bool(b)) => Ok(RtValue::Bool(match op {
            BinOp::Eq => a == b,
            BinOp::Ne => a != b,
            _ => {
                return Err(RuntimeError::InvalidModule(
                    "unsupported boolean arithmetic".into(),
                ))
            }
        })),
        (RtValue::Int(a), RtValue::Int(b)) => {
            let ty = match dest_ty {
                Type::Bool => Type::Int,
                t => t.clone(),
            };
            let unsigned = matches!(
                ty,
                Type::Byte | Type::U8 | Type::U16 | Type::U32 | Type::U64
            );
            let result = match op {
                BinOp::Add => Some(a.wrapping_add(*b)),
                BinOp::Sub => Some(a.wrapping_sub(*b)),
                BinOp::Mul => Some(a.wrapping_mul(*b)),
                BinOp::Div => {
                    if *b == 0 {
                        return Err(RuntimeError::DivisionByZero);
                    }
                    Some(if unsigned {
                        ((*a as u64) / (*b as u64)) as i64
                    } else {
                        a.wrapping_div(*b)
                    })
                }
                BinOp::Rem => {
                    if *b == 0 {
                        return Err(RuntimeError::DivisionByZero);
                    }
                    Some(if unsigned {
                        ((*a as u64) % (*b as u64)) as i64
                    } else {
                        a.wrapping_rem(*b)
                    })
                }
                BinOp::Min => Some(if unsigned {
                    std::cmp::min(*a as u64, *b as u64) as i64
                } else {
                    *a.min(b)
                }),
                BinOp::Max => Some(if unsigned {
                    std::cmp::max(*a as u64, *b as u64) as i64
                } else {
                    *a.max(b)
                }),
                BinOp::Eq => return Ok(RtValue::Bool(a == b)),
                BinOp::Ne => return Ok(RtValue::Bool(a != b)),
                BinOp::Lt => {
                    return Ok(RtValue::Bool(if unsigned {
                        (*a as u64) < (*b as u64)
                    } else {
                        a < b
                    }))
                }
                BinOp::Le => {
                    return Ok(RtValue::Bool(if unsigned {
                        (*a as u64) <= (*b as u64)
                    } else {
                        a <= b
                    }))
                }
                BinOp::Gt => {
                    return Ok(RtValue::Bool(if unsigned {
                        (*a as u64) > (*b as u64)
                    } else {
                        a > b
                    }))
                }
                BinOp::Ge => {
                    return Ok(RtValue::Bool(if unsigned {
                        (*a as u64) >= (*b as u64)
                    } else {
                        a >= b
                    }))
                }
            };
            let v = result.unwrap_or(0);
            if ty == Type::Bool {
                Ok(RtValue::Bool(v != 0))
            } else {
                Ok(RtValue::Int(normalize_int(&ty, v)))
            }
        }
        (RtValue::Float(a), RtValue::Float(b)) => {
            let ty = match dest_ty {
                Type::Bool => Type::Float,
                t => t.clone(),
            };
            let v = match op {
                BinOp::Add => *a + *b,
                BinOp::Sub => *a - *b,
                BinOp::Mul => *a * *b,
                BinOp::Div => *a / *b,
                BinOp::Rem => *a % *b,
                BinOp::Min => a.min(*b),
                BinOp::Max => a.max(*b),
                BinOp::Eq => return Ok(RtValue::Bool(a == b)),
                BinOp::Ne => return Ok(RtValue::Bool(a != b)),
                BinOp::Lt => return Ok(RtValue::Bool(a < b)),
                BinOp::Le => return Ok(RtValue::Bool(a <= b)),
                BinOp::Gt => return Ok(RtValue::Bool(a > b)),
                BinOp::Ge => return Ok(RtValue::Bool(a >= b)),
            };
            Ok(RtValue::Float(normalize_float(&ty, v)))
        }
        _ => Err(RuntimeError::InvalidModule(
            "operand types do not match".into(),
        )),
    }
}

fn eval_unop(op: UnOp, dest_ty: &Type, v: RtValue) -> Result<RtValue, RuntimeError> {
    match (op, v) {
        (UnOp::Neg, RtValue::Int(i)) => Ok(RtValue::Int(normalize_int(dest_ty, i.wrapping_neg()))),
        (UnOp::Neg, RtValue::Float(f)) => Ok(RtValue::Float(normalize_float(dest_ty, -f))),
        (UnOp::Not, RtValue::Bool(b)) => Ok(RtValue::Bool(!b)),
        (UnOp::Sqrt, RtValue::Float(f)) => Ok(RtValue::Float(normalize_float(dest_ty, f.sqrt()))),
        (UnOp::Abs, RtValue::Int(i)) => Ok(RtValue::Int(normalize_int(dest_ty, i.wrapping_abs()))),
        (UnOp::Abs, RtValue::Float(f)) => Ok(RtValue::Float(normalize_float(dest_ty, f.abs()))),
        (op, v) => Err(RuntimeError::InvalidModule(format!(
            "unary operation {op:?} on {v:?}"
        ))),
    }
}

fn eval_convert(from: &Type, to: &Type, v: RtValue) -> Result<RtValue, RuntimeError> {
    if from == to {
        return Ok(v);
    }
    match (&v, from, to) {
        (RtValue::Int(i), f, t) if f.is_integer() && t.is_integer() => {
            let val = if matches!(f, Type::U64) {
                *i as u64 as i64
            } else {
                *i
            };
            Ok(RtValue::Int(normalize_int(t, val)))
        }
        (RtValue::Int(i), f, t) if f.is_integer() && t.is_float() => {
            let val = if matches!(f, Type::U64) {
                *i as u64 as f64
            } else {
                *i as f64
            };
            Ok(RtValue::Float(normalize_float(t, val)))
        }
        (RtValue::Float(x), f, t) if f.is_float() && t.is_integer() => {
            let val = if t.is_signed() {
                *x as i64
            } else {
                *x as u64 as i64
            };
            Ok(RtValue::Int(normalize_int(t, val)))
        }
        (RtValue::Float(x), f, t) if f.is_float() && t.is_float() => {
            Ok(RtValue::Float(normalize_float(t, *x)))
        }
        (RtValue::Bool(b), Type::Bool, t) if t.is_integer() => {
            Ok(RtValue::Int(normalize_int(t, i64::from(*b))))
        }
        (RtValue::Bool(b), Type::Bool, t) if t.is_float() => {
            Ok(RtValue::Float(if *b { 1.0 } else { 0.0 }))
        }
        (RtValue::Int(i), f, Type::Bool) if f.is_integer() => Ok(RtValue::Bool(*i != 0)),
        (RtValue::Float(x), f, Type::Bool) if f.is_float() => Ok(RtValue::Bool(*x != 0.0)),
        _ => Err(RuntimeError::InvalidModule(format!(
            "cannot convert {from} to {to}"
        ))),
    }
}

fn format_value(ty: &Type, v: &RtValue, out: &mut String) {
    match v {
        RtValue::Unit => out.push_str("()"),
        RtValue::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        RtValue::Int(i) => {
            if matches!(ty, Type::U64) {
                out.push_str(&(*i as u64).to_string());
            } else {
                out.push_str(&i.to_string());
            }
        }
        RtValue::Float(f) => {
            if matches!(ty, Type::F32) {
                let f = *f as f32;
                out.push_str(&format!("{f}"));
            } else {
                out.push_str(&format!("{f}"));
            }
        }
        RtValue::Str(s) => out.push_str(s),
        RtValue::Array(arr) => {
            let arr = arr.borrow();
            out.push('[');
            for (i, item) in arr.data.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                format_value(&arr.elem_ty, item, out);
            }
            out.push(']');
        }
    }
}
