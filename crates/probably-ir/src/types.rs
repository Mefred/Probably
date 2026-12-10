//! The strict type language of Probably IR.

use std::fmt;

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Type {
    Unit,
    Bool,
    /// Default signed integer, documented as 64-bit two's complement.
    Int,
    /// Default floating point, documented as IEEE-754 binary64.
    Float,
    Str,
    Byte,
    I8,
    I16,
    I32,
    I64,
    U8,
    U16,
    U32,
    U64,
    F32,
    F64,
    Array(Box<Type>),
}

impl Type {
    pub fn array(inner: Type) -> Type {
        Type::Array(Box::new(inner))
    }

    pub fn is_integer(&self) -> bool {
        matches!(
            self,
            Type::Int
                | Type::Byte
                | Type::I8
                | Type::I16
                | Type::I32
                | Type::I64
                | Type::U8
                | Type::U16
                | Type::U32
                | Type::U64
        )
    }

    pub fn is_signed(&self) -> bool {
        matches!(
            self,
            Type::Int | Type::I8 | Type::I16 | Type::I32 | Type::I64
        )
    }

    pub fn is_float(&self) -> bool {
        matches!(self, Type::Float | Type::F32 | Type::F64)
    }

    pub fn is_numeric(&self) -> bool {
        self.is_integer() || self.is_float()
    }

    pub fn is_scalar(&self) -> bool {
        !matches!(self, Type::Array(_))
    }

    pub fn int_bits(&self) -> u32 {
        match self {
            Type::Int | Type::I64 | Type::U64 => 64,
            Type::I32 | Type::U32 => 32,
            Type::I16 | Type::U16 => 16,
            Type::I8 | Type::U8 | Type::Byte => 8,
            _ => 64,
        }
    }

    /// Whether a print operation is defined for this type in every backend.
    pub fn is_printable(&self) -> bool {
        match self {
            Type::Array(inner) => inner.is_scalar(),
            _ => true,
        }
    }

    /// The type used for array storage in the native backend.
    pub fn is_stringy(&self) -> bool {
        matches!(self, Type::Str)
    }

    pub fn name(&self) -> String {
        match self {
            Type::Unit => "unit".to_string(),
            Type::Bool => "bool".to_string(),
            Type::Int => "int".to_string(),
            Type::Float => "float".to_string(),
            Type::Str => "str".to_string(),
            Type::Byte => "byte".to_string(),
            Type::I8 => "i8".to_string(),
            Type::I16 => "i16".to_string(),
            Type::I32 => "i32".to_string(),
            Type::I64 => "i64".to_string(),
            Type::U8 => "u8".to_string(),
            Type::U16 => "u16".to_string(),
            Type::U32 => "u32".to_string(),
            Type::U64 => "u64".to_string(),
            Type::F32 => "f32".to_string(),
            Type::F64 => "f64".to_string(),
            Type::Array(inner) => format!("[{}]", inner.name()),
        }
    }

    pub fn parse(name: &str) -> Option<Type> {
        Some(match name.trim() {
            "unit" | "()" => Type::Unit,
            "bool" => Type::Bool,
            "int" => Type::Int,
            "float" => Type::Float,
            "str" => Type::Str,
            "byte" => Type::Byte,
            "i8" => Type::I8,
            "i16" => Type::I16,
            "i32" => Type::I32,
            "i64" => Type::I64,
            "u8" => Type::U8,
            "u16" => Type::U16,
            "u32" => Type::U32,
            "u64" => Type::U64,
            "f32" => Type::F32,
            "f64" => Type::F64,
            other if other.starts_with('[') && other.ends_with(']') => {
                Type::Array(Box::new(Type::parse(&other[1..other.len() - 1])?))
            }
            _ => return None,
        })
    }
}

impl fmt::Display for Type {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.name())
    }
}
