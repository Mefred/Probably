//! Strict typed intermediate representation.
//!
//! Unlike the AST, IR has no missing information, no unknown types and no
//! competing interpretations.  Every symbol reference is validated and every
//! operation has explicit semantics.  The verifier in [`crate::verify`] is the
//! gate between inference and execution/code generation.

use crate::types::Type;
use probably_syntax::Span;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FuncId(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct LocalId(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BlockId(pub u32);

impl FuncId {
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

impl LocalId {
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

impl BlockId {
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

/// Source provenance.  Function-level granularity is guaranteed; individual
/// locals may also carry a span.  The compiler keeps the richer AST spans while
/// repairing and lowers a stable, attributed IR.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Provenance {
    pub file: Option<String>,
    pub span: Option<Span>,
    pub note: Option<String>,
}

impl Provenance {
    pub fn file(name: impl Into<String>) -> Self {
        Self {
            file: Some(name.into()),
            span: None,
            note: None,
        }
    }

    pub fn with_span(mut self, span: Span) -> Self {
        self.span = Some(span);
        self
    }

    pub fn with_note(mut self, note: impl Into<String>) -> Self {
        self.note = Some(note.into());
        self
    }
}

#[derive(Clone, Debug)]
pub struct Module {
    pub functions: Vec<Function>,
    pub entry: FuncId,
    pub provenance: Option<String>,
}

impl Module {
    pub fn function(&self, id: FuncId) -> Option<&Function> {
        self.functions.get(id.index())
    }

    pub fn function_mut(&mut self, id: FuncId) -> Option<&mut Function> {
        self.functions.get_mut(id.index())
    }

    pub fn function_id(&self, name: &str) -> Option<FuncId> {
        self.functions
            .iter()
            .position(|f| f.name == name)
            .map(|i| FuncId(i as u32))
    }

    pub fn entry_function(&self) -> &Function {
        &self.functions[self.entry.index()]
    }
}

#[derive(Clone, Debug)]
pub struct Function {
    pub name: String,
    pub params: Vec<LocalId>,
    pub ret: Type,
    pub locals: Vec<LocalDecl>,
    pub blocks: Vec<Block>,
    pub entry: BlockId,
    pub provenance: Option<Provenance>,
    pub synthesized: bool,
}

impl Function {
    pub fn local(&self, id: LocalId) -> Option<&LocalDecl> {
        self.locals.get(id.index())
    }

    pub fn local_type(&self, id: LocalId) -> Option<&Type> {
        self.locals.get(id.index()).map(|l| &l.ty)
    }
}

#[derive(Clone, Debug)]
pub struct LocalDecl {
    pub name: String,
    pub ty: Type,
    pub mutable: bool,
    pub span: Option<Span>,
}

#[derive(Clone, Debug, Default)]
pub struct Block {
    pub instrs: Vec<Instr>,
    pub term: Terminator,
}

#[derive(Clone, Debug)]
pub enum Instr {
    Const {
        dest: LocalId,
        value: Const,
    },
    Copy {
        dest: LocalId,
        src: Value,
    },
    BinOp {
        dest: LocalId,
        op: BinOp,
        lhs: Value,
        rhs: Value,
    },
    UnOp {
        dest: LocalId,
        op: UnOp,
        value: Value,
    },
    Convert {
        dest: LocalId,
        from: Type,
        to: Type,
        value: Value,
    },
    Call {
        dest: Option<LocalId>,
        func: FuncId,
        args: Vec<Value>,
    },
    Print {
        value: Value,
    },
    MakeArray {
        dest: LocalId,
        elem_ty: Type,
        elems: Vec<Value>,
    },
    Index {
        dest: LocalId,
        array: Value,
        index: Value,
    },
    SetIndex {
        array: Value,
        index: Value,
        value: Value,
    },
    Len {
        dest: LocalId,
        value: Value,
    },
}

impl Instr {
    pub fn dest(&self) -> Option<LocalId> {
        match self {
            Instr::Const { dest, .. }
            | Instr::Copy { dest, .. }
            | Instr::BinOp { dest, .. }
            | Instr::UnOp { dest, .. }
            | Instr::Convert { dest, .. }
            | Instr::MakeArray { dest, .. }
            | Instr::Index { dest, .. }
            | Instr::Len { dest, .. } => Some(*dest),
            Instr::Call { dest, .. } => *dest,
            Instr::Print { .. } | Instr::SetIndex { .. } => None,
        }
    }

    pub fn values(&self) -> Vec<&Value> {
        match self {
            Instr::Const { .. } => Vec::new(),
            Instr::Copy { src, .. } => vec![src],
            Instr::BinOp { lhs, rhs, .. } => vec![lhs, rhs],
            Instr::UnOp { value, .. } | Instr::Convert { value, .. } | Instr::Len { value, .. } => {
                vec![value]
            }
            Instr::Call { args, .. } => args.iter().collect(),
            Instr::Print { value } => vec![value],
            Instr::MakeArray { elems, .. } => elems.iter().collect(),
            Instr::Index { array, index, .. } => vec![array, index],
            Instr::SetIndex {
                array,
                index,
                value,
            } => vec![array, index, value],
        }
    }
}

#[derive(Clone, Debug, Default)]
pub enum Terminator {
    Jump(BlockId),
    Branch {
        cond: Value,
        then_block: BlockId,
        else_block: BlockId,
    },
    Return(Option<Value>),
    #[default]
    Unreachable,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Local(LocalId),
    Const(Const),
}

impl Value {
    pub fn ty(&self, func: &Function) -> Option<Type> {
        match self {
            Value::Local(id) => func.local_type(*id).cloned(),
            Value::Const(c) => Some(c.ty()),
        }
    }

    pub fn local(id: LocalId) -> Self {
        Value::Local(id)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Const {
    Unit,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
}

impl Const {
    pub fn ty(&self) -> Type {
        match self {
            Const::Unit => Type::Unit,
            Const::Bool(_) => Type::Bool,
            Const::Int(_) => Type::Int,
            Const::Float(_) => Type::Float,
            Const::Str(_) => Type::Str,
        }
    }

    /// Whether this constant can initialize a local of `ty`.  Integer widths
    /// deliberately share one constant representation; the local type supplies
    /// the width and signedness.
    pub fn fits(&self, ty: &Type) -> bool {
        match (self, ty) {
            (Const::Unit, Type::Unit) => true,
            (Const::Bool(_), Type::Bool) => true,
            (Const::Int(_), t) if t.is_integer() => true,
            (Const::Float(_), t) if t.is_float() => true,
            (Const::Str(_), Type::Str) => true,
            _ => false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Min,
    Max,
}

impl BinOp {
    pub fn text(self) -> &'static str {
        match self {
            BinOp::Add => "add",
            BinOp::Sub => "sub",
            BinOp::Mul => "mul",
            BinOp::Div => "div",
            BinOp::Rem => "rem",
            BinOp::Eq => "eq",
            BinOp::Ne => "ne",
            BinOp::Lt => "lt",
            BinOp::Le => "le",
            BinOp::Gt => "gt",
            BinOp::Ge => "ge",
            BinOp::Min => "min",
            BinOp::Max => "max",
        }
    }

    pub fn is_comparison(self) -> bool {
        matches!(
            self,
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnOp {
    Neg,
    Not,
    Sqrt,
    Abs,
}
