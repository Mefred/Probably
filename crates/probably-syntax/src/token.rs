//! Token vocabulary for the byte-native lexer.

use crate::diagnostic::Span;

#[derive(Clone, Debug, PartialEq)]
pub enum TokenKind {
    Identifier(String),
    Int(i64),
    Float(f64),
    /// Decoded string bytes.  May contain arbitrary bytes when escapes are used.
    Str(Vec<u8>),
    Bool(bool),

    KwFn,
    KwLet,
    KwMut,
    KwIf,
    KwElse,
    KwFor,
    KwIn,
    KwWhile,
    KwReturn,
    KwBreak,
    KwContinue,
    KwStruct,
    KwImpl,
    KwSelf,
    KwTrue,
    KwFalse,

    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    Bang,
    EqEq,
    NotEq,
    Lt,
    Le,
    Gt,
    Ge,
    AndAnd,
    OrOr,
    Amp,
    Pipe,
    Caret,
    Tilde,
    Shl,
    Shr,
    Eq,
    PlusEq,
    MinusEq,
    StarEq,
    SlashEq,
    PercentEq,
    Arrow,
    FatArrow,
    DotDot,
    Dot,
    Comma,
    Colon,
    Semicolon,
    LParen,
    RParen,
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    At,

    /// A contiguous region of bytes that had no textual token interpretation.
    Unknown(Vec<u8>),
    Eof,
}

impl TokenKind {
    pub fn keyword_text(&self) -> Option<&'static str> {
        Some(match self {
            TokenKind::KwFn => "fn",
            TokenKind::KwLet => "let",
            TokenKind::KwMut => "mut",
            TokenKind::KwIf => "if",
            TokenKind::KwElse => "else",
            TokenKind::KwFor => "for",
            TokenKind::KwIn => "in",
            TokenKind::KwWhile => "while",
            TokenKind::KwReturn => "return",
            TokenKind::KwBreak => "break",
            TokenKind::KwContinue => "continue",
            TokenKind::KwStruct => "struct",
            TokenKind::KwImpl => "impl",
            TokenKind::KwSelf => "self",
            TokenKind::KwTrue => "true",
            TokenKind::KwFalse => "false",
            _ => return None,
        })
    }

    pub fn describe(&self) -> String {
        match self {
            TokenKind::Identifier(s) => format!("identifier `{s}`"),
            TokenKind::Int(v) => format!("integer `{v}`"),
            TokenKind::Float(v) => format!("float `{v}`"),
            TokenKind::Str(_) => "string literal".to_string(),
            TokenKind::Bool(v) => format!("`{v}`"),
            TokenKind::Unknown(bytes) => format!("{} unrecognized byte(s)", bytes.len()),
            TokenKind::Eof => "end of file".to_string(),
            other => other
                .keyword_text()
                .map(|s| format!("keyword `{s}`"))
                .unwrap_or_else(|| format!("{:?}", other)),
        }
    }

    /// True if this token can begin a primary expression.
    pub fn starts_expr(&self) -> bool {
        matches!(
            self,
            TokenKind::Identifier(_)
                | TokenKind::Int(_)
                | TokenKind::Float(_)
                | TokenKind::Str(_)
                | TokenKind::Bool(_)
                | TokenKind::LParen
                | TokenKind::LBracket
                | TokenKind::KwTrue
                | TokenKind::KwFalse
                | TokenKind::Minus
                | TokenKind::Bang
        )
    }

    /// True if this token is a statement keyword (used for delimiter recovery).
    pub fn starts_statement(&self) -> bool {
        matches!(
            self,
            TokenKind::KwLet
                | TokenKind::KwIf
                | TokenKind::KwFor
                | TokenKind::KwWhile
                | TokenKind::KwReturn
                | TokenKind::KwBreak
                | TokenKind::KwContinue
                | TokenKind::KwFn
                | TokenKind::KwStruct
                | TokenKind::KwImpl
        )
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Token {
    pub kind: TokenKind,
    pub span: Span,
}

impl Token {
    /// Returns the token's original spelling in its source buffer.
    pub fn raw<'a>(&self, source: &'a [u8]) -> Option<&'a [u8]> {
        source.get(self.span.start..self.span.end)
    }

    pub fn new(kind: TokenKind, span: Span) -> Self {
        Self { kind, span }
    }
}
