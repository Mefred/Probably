//! Byte-native lexer.
//!
//! The lexer consumes every byte of the input exactly once.  Recognizable
//! textual regions become tokens; everything else becomes an `Unknown` token
//! whose span remains available to later interpretation.  The primary token
//! stream is deterministic.  A token lattice is future work.

use crate::diagnostic::{Repair, RepairKind, Span};
use crate::token::{Token, TokenKind};

pub struct LexOutput {
    pub tokens: Vec<Token>,
    pub repairs: Vec<Repair>,
    /// Bytes covered by `Unknown` tokens.
    pub unknown_bytes: usize,
}

pub fn lex(bytes: &[u8]) -> LexOutput {
    Lexer::new(bytes, false).run()
}

/// Lex alternative literal conventions while retaining the original token spans.
pub fn lex_layout(bytes: &[u8]) -> LexOutput {
    Lexer::new(bytes, true).run()
}

struct Lexer<'a> {
    bytes: &'a [u8],
    layout: bool,
    pos: usize,
    tokens: Vec<Token>,
    repairs: Vec<Repair>,
    unknown_bytes: usize,
}

impl<'a> Lexer<'a> {
    fn new(bytes: &'a [u8], layout: bool) -> Self {
        Self {
            bytes,
            layout,
            pos: 0,
            tokens: Vec::new(),
            repairs: Vec::new(),
            unknown_bytes: 0,
        }
    }

    fn run(mut self) -> LexOutput {
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            match b {
                b' ' | b'\t' | b'\r' | b'\n' => {
                    self.pos += 1;
                    continue;
                }
                b'/' if self.peek(1) == Some(b'/') => {
                    self.skip_line_comment();
                    continue;
                }
                b'/' if self.peek(1) == Some(b'*') => {
                    self.skip_block_comment();
                    continue;
                }
                // Alternative-language line comment.  This is deliberately
                // restricted to `#` followed by whitespace, a shebang, or
                // end-of-line so arbitrary binary hashes remain visible as
                // unknown bytes when they are not in comment position.
                b'#' if self.layout
                    || self.pos == 0
                    || self.peek(1).is_none()
                    || self
                        .peek(1)
                        .is_some_and(|c| c.is_ascii_whitespace() || c == b'!') =>
                {
                    self.skip_line_comment();
                    continue;
                }
                _ => {}
            }

            let start = self.pos;
            if b.is_ascii_alphabetic() || b == b'_' {
                self.lex_identifier();
            } else if b.is_ascii_digit() {
                self.lex_number();
            } else if b == b'"' || b == b'\'' {
                self.lex_string(b, start, false);
            } else if self.lex_operator() {
                // consumed by lex_operator
            } else {
                self.lex_unknown();
            }
            if self.pos == start {
                // Defensive progress guarantee.
                self.pos += 1;
            }
        }
        self.tokens
            .push(Token::new(TokenKind::Eof, Span::empty(self.bytes.len())));
        LexOutput {
            tokens: self.tokens,
            repairs: self.repairs,
            unknown_bytes: self.unknown_bytes,
        }
    }

    fn peek(&self, offset: usize) -> Option<u8> {
        self.bytes.get(self.pos + offset).copied()
    }

    fn skip_line_comment(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos] != b'\n' {
            self.pos += 1;
        }
    }

    fn skip_block_comment(&mut self) {
        let start = self.pos;
        self.pos += 2;
        let mut depth = 1usize;
        while self.pos < self.bytes.len() {
            if self.bytes[self.pos] == b'/' && self.peek(1) == Some(b'*') {
                depth += 1;
                self.pos += 2;
            } else if self.bytes[self.pos] == b'*' && self.peek(1) == Some(b'/') {
                depth -= 1;
                self.pos += 2;
                if depth == 0 {
                    return;
                }
            } else {
                self.pos += 1;
            }
        }
        self.repairs.push(
            Repair::new(
                RepairKind::InsertDelimiter,
                1,
                "inserted missing `*/` at end of file",
                Span::empty(self.bytes.len()),
            )
            .with_replacement("*/"),
        );
        let _ = start;
    }

    fn lex_identifier(&mut self) {
        let start = self.pos;
        self.pos += 1;
        while let Some(b) = self.peek(0) {
            if b.is_ascii_alphanumeric() || b == b'_' {
                self.pos += 1;
            } else {
                break;
            }
        }
        if self.layout && self.peek(0).is_some_and(|b| matches!(b, b'"' | b'\'')) {
            let raw = self.bytes[start..self.pos]
                .iter()
                .any(|b| b.eq_ignore_ascii_case(&b'r'));
            self.lex_string(self.bytes[self.pos], start, raw);
            return;
        }
        let text = String::from_utf8_lossy(&self.bytes[start..self.pos]).into_owned();
        let kind = match text.as_str() {
            "fn" => TokenKind::KwFn,
            "let" => TokenKind::KwLet,
            "mut" => TokenKind::KwMut,
            "if" => TokenKind::KwIf,
            "else" => TokenKind::KwElse,
            "for" => TokenKind::KwFor,
            "in" => TokenKind::KwIn,
            "while" => TokenKind::KwWhile,
            "return" => TokenKind::KwReturn,
            "break" => TokenKind::KwBreak,
            "continue" => TokenKind::KwContinue,
            "struct" => TokenKind::KwStruct,
            "impl" => TokenKind::KwImpl,
            "self" => TokenKind::KwSelf,
            "true" => TokenKind::Bool(true),
            "false" => TokenKind::Bool(false),
            _ => TokenKind::Identifier(text),
        };
        self.tokens
            .push(Token::new(kind, Span::new(start, self.pos)));
    }

    fn lex_number(&mut self) {
        let start = self.pos;
        let mut radix = 10u32;
        if self.bytes[self.pos] == b'0' {
            match self.peek(1) {
                Some(b'x') | Some(b'X') => {
                    radix = 16;
                    self.pos += 2;
                }
                Some(b'b') | Some(b'B') => {
                    radix = 2;
                    self.pos += 2;
                }
                Some(b'o') | Some(b'O') => {
                    radix = 8;
                    self.pos += 2;
                }
                _ => {}
            }
        }
        if radix != 10 {
            let digits_start = self.pos;
            while let Some(b) = self.peek(0) {
                if b == b'_' || (b as char).is_digit(radix) {
                    self.pos += 1;
                } else {
                    break;
                }
            }
            let raw: String = self.bytes[digits_start..self.pos]
                .iter()
                .filter(|&&b| b != b'_')
                .map(|&b| b as char)
                .collect();
            match i64::from_str_radix(&raw, radix) {
                Ok(v) => self
                    .tokens
                    .push(Token::new(TokenKind::Int(v), Span::new(start, self.pos))),
                Err(_) => {
                    self.repairs.push(Repair::new(
                        RepairKind::ReplaceToken,
                        2,
                        "integer literal out of range; using 0",
                        Span::new(start, self.pos),
                    ));
                    self.tokens
                        .push(Token::new(TokenKind::Int(0), Span::new(start, self.pos)));
                }
            }
            return;
        }

        let mut is_float = false;
        while let Some(b) = self.peek(0) {
            if b.is_ascii_digit() || b == b'_' {
                self.pos += 1;
            } else {
                break;
            }
        }
        if self.peek(0) == Some(b'.') && self.peek(1) != Some(b'.') {
            is_float = true;
            self.pos += 1;
            while let Some(b) = self.peek(0) {
                if b.is_ascii_digit() || b == b'_' {
                    self.pos += 1;
                } else {
                    break;
                }
            }
        }
        if matches!(self.peek(0), Some(b'e') | Some(b'E')) {
            let save = self.pos;
            is_float = true;
            self.pos += 1;
            if matches!(self.peek(0), Some(b'+') | Some(b'-')) {
                self.pos += 1;
            }
            let exp_start = self.pos;
            while self.peek(0).is_some_and(|b| b.is_ascii_digit()) {
                self.pos += 1;
            }
            if self.pos == exp_start {
                self.pos = save;
            }
        }
        let raw: String = self.bytes[start..self.pos]
            .iter()
            .filter(|&&b| b != b'_')
            .map(|&b| b as char)
            .collect();
        let span = Span::new(start, self.pos);
        if is_float {
            match raw.parse::<f64>() {
                Ok(v) => self.tokens.push(Token::new(TokenKind::Float(v), span)),
                Err(_) => {
                    self.repairs.push(Repair::new(
                        RepairKind::ReplaceToken,
                        2,
                        "float literal out of range; using 0.0",
                        span,
                    ));
                    self.tokens.push(Token::new(TokenKind::Float(0.0), span));
                }
            }
        } else {
            match raw.parse::<i64>() {
                Ok(v) => self.tokens.push(Token::new(TokenKind::Int(v), span)),
                Err(_) => {
                    self.repairs.push(Repair::new(
                        RepairKind::ReplaceToken,
                        2,
                        "integer literal out of range; using 0",
                        span,
                    ));
                    self.tokens.push(Token::new(TokenKind::Int(0), span));
                }
            }
        }
    }

    fn lex_string(&mut self, quote: u8, start: usize, raw: bool) {
        let delimiter = [quote; 3];
        let triple = self.layout && self.bytes[self.pos..].starts_with(&delimiter);
        let width = if triple { 3 } else { 1 };
        self.pos += width;
        let mut out = Vec::new();
        let mut terminated = false;
        while let Some(b) = self.peek(0) {
            if self.bytes[self.pos..].starts_with(&delimiter[..width]) {
                self.pos += width;
                terminated = true;
                break;
            }
            if b == b'\n' && quote == b'"' && !triple {
                break;
            }
            if b == b'\\' {
                self.pos += 1;
                let esc = match self.peek(0) {
                    Some(c) => c,
                    None => break,
                };
                self.pos += 1;
                if raw {
                    out.extend_from_slice(&[b'\\', esc]);
                    continue;
                }
                match esc {
                    b'n' => out.push(b'\n'),
                    b'r' => out.push(b'\r'),
                    b't' => out.push(b'\t'),
                    b'0' => out.push(0),
                    b'\\' => out.push(b'\\'),
                    b'"' => out.push(b'"'),
                    b'\'' => out.push(b'\''),
                    b'x' => {
                        let hi = self.peek(0).and_then(hex_val);
                        let lo = self.peek(1).and_then(hex_val);
                        match (hi, lo) {
                            (Some(h), Some(l)) => {
                                out.push((h << 4) | l);
                                self.pos += 2;
                            }
                            _ => {
                                out.push(b'x');
                                self.repairs.push(Repair::new(
                                    RepairKind::ReplaceToken,
                                    1,
                                    "invalid `\\x` escape; kept `x`",
                                    Span::new(self.pos.saturating_sub(1), self.pos),
                                ));
                            }
                        }
                    }
                    b'u' if self.peek(0) == Some(b'{') => {
                        self.pos += 1;
                        let hex_start = self.pos;
                        while self.peek(0).is_some_and(|c| c.is_ascii_hexdigit()) {
                            self.pos += 1;
                        }
                        let hex = &self.bytes[hex_start..self.pos];
                        if self.peek(0) == Some(b'}') {
                            self.pos += 1;
                        }
                        let raw = String::from_utf8_lossy(hex);
                        match u32::from_str_radix(&raw, 16).ok().and_then(char::from_u32) {
                            Some(ch) => {
                                let mut buf = [0u8; 4];
                                out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                            }
                            None => {
                                out.push(b'?');
                                self.repairs.push(Repair::new(
                                    RepairKind::ReplaceToken,
                                    1,
                                    "invalid unicode escape; inserted `?`",
                                    Span::new(hex_start, self.pos),
                                ));
                            }
                        }
                    }
                    other => {
                        if self.layout {
                            out.push(b'\\');
                        }
                        out.push(other);
                        self.repairs.push(Repair::new(
                            RepairKind::ReplaceToken,
                            1,
                            format!("unknown escape `\\{}`; kept the character", other as char),
                            Span::new(self.pos.saturating_sub(1), self.pos),
                        ));
                    }
                }
            } else {
                out.push(b);
                self.pos += 1;
            }
        }
        if !terminated {
            self.repairs.push(
                Repair::new(
                    RepairKind::InsertDelimiter,
                    1,
                    "inserted missing closing quote",
                    Span::empty(self.pos),
                )
                .with_replacement(if quote == b'"' { "\"" } else { "'" }),
            );
        }
        if quote == b'\'' {
            self.repairs.push(Repair::new(
                RepairKind::ReplaceToken,
                1,
                "single-quoted string interpreted as a string literal",
                Span::new(start, self.pos),
            ));
        }
        self.tokens
            .push(Token::new(TokenKind::Str(out), Span::new(start, self.pos)));
    }

    fn lex_operator(&mut self) -> bool {
        let start = self.pos;
        let two = |a: u8, b: u8| self.peek(0) == Some(a) && self.peek(1) == Some(b);
        let (kind, len) = if two(b'=', b'=') {
            (TokenKind::EqEq, 2)
        } else if two(b'!', b'=') {
            (TokenKind::NotEq, 2)
        } else if two(b'<', b'=') {
            (TokenKind::Le, 2)
        } else if two(b'>', b'=') {
            (TokenKind::Ge, 2)
        } else if two(b'&', b'&') {
            (TokenKind::AndAnd, 2)
        } else if two(b'|', b'|') {
            (TokenKind::OrOr, 2)
        } else if two(b'<', b'<') {
            (TokenKind::Shl, 2)
        } else if two(b'>', b'>') {
            (TokenKind::Shr, 2)
        } else if two(b'+', b'=') {
            (TokenKind::PlusEq, 2)
        } else if two(b'-', b'=') {
            (TokenKind::MinusEq, 2)
        } else if two(b'*', b'=') {
            (TokenKind::StarEq, 2)
        } else if two(b'/', b'=') {
            (TokenKind::SlashEq, 2)
        } else if two(b'%', b'=') {
            (TokenKind::PercentEq, 2)
        } else if two(b'-', b'>') {
            (TokenKind::Arrow, 2)
        } else if two(b'=', b'>') {
            (TokenKind::FatArrow, 2)
        } else if two(b'.', b'.') {
            (TokenKind::DotDot, 2)
        } else {
            match self.bytes[self.pos] {
                b'+' => (TokenKind::Plus, 1),
                b'-' => (TokenKind::Minus, 1),
                b'*' => (TokenKind::Star, 1),
                b'/' => (TokenKind::Slash, 1),
                b'%' => (TokenKind::Percent, 1),
                b'!' => (TokenKind::Bang, 1),
                b'<' => (TokenKind::Lt, 1),
                b'>' => (TokenKind::Gt, 1),
                b'&' => (TokenKind::Amp, 1),
                b'|' => (TokenKind::Pipe, 1),
                b'^' => (TokenKind::Caret, 1),
                b'~' => (TokenKind::Tilde, 1),
                b'=' => (TokenKind::Eq, 1),
                b'.' => (TokenKind::Dot, 1),
                b',' => (TokenKind::Comma, 1),
                b':' => (TokenKind::Colon, 1),
                b';' => (TokenKind::Semicolon, 1),
                b'(' => (TokenKind::LParen, 1),
                b')' => (TokenKind::RParen, 1),
                b'{' => (TokenKind::LBrace, 1),
                b'}' => (TokenKind::RBrace, 1),
                b'[' => (TokenKind::LBracket, 1),
                b']' => (TokenKind::RBracket, 1),
                b'@' => (TokenKind::At, 1),
                _ => return false,
            }
        };
        self.pos += len;
        self.tokens
            .push(Token::new(kind, Span::new(start, self.pos)));
        true
    }

    fn lex_unknown(&mut self) {
        let start = self.pos;
        while let Some(b) = self.peek(0) {
            if b.is_ascii_whitespace()
                || b.is_ascii_alphanumeric()
                || b == b'_'
                || b == b'"'
                || b == b'\''
                || b == b'#'
                || is_ascii_punct(b)
            {
                break;
            }
            self.pos += 1;
        }
        if self.pos == start {
            self.pos += 1;
        }
        let bytes = self.bytes[start..self.pos].to_vec();
        self.unknown_bytes += bytes.len();
        self.tokens.push(Token::new(
            TokenKind::Unknown(bytes),
            Span::new(start, self.pos),
        ));
    }
}

fn is_ascii_punct(b: u8) -> bool {
    matches!(
        b,
        b'+' | b'-'
            | b'*'
            | b'/'
            | b'%'
            | b'!'
            | b'<'
            | b'>'
            | b'&'
            | b'|'
            | b'^'
            | b'~'
            | b'='
            | b'.'
            | b','
            | b':'
            | b';'
            | b'('
            | b')'
            | b'{'
            | b'}'
            | b'['
            | b']'
            | b'@'
    )
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lexes_range_without_float_confusion() {
        let out = lex(b"0..10");
        let kinds: Vec<_> = out.tokens.iter().map(|t| t.kind.clone()).collect();
        assert_eq!(
            kinds,
            vec![
                TokenKind::Int(0),
                TokenKind::DotDot,
                TokenKind::Int(10),
                TokenKind::Eof
            ]
        );
    }

    #[test]
    fn covers_all_bytes() {
        let bytes: Vec<u8> = (0..=255).collect();
        let out = lex(&bytes);
        let mut covered = vec![false; bytes.len()];
        for token in out.tokens.iter().take_while(|t| t.kind != TokenKind::Eof) {
            for slot in &mut covered[token.span.start..token.span.end] {
                *slot = true;
            }
        }
        for (i, marked) in covered.iter().enumerate() {
            if !bytes[i].is_ascii_whitespace() {
                assert!(*marked, "byte {i} was not covered by any token");
            }
        }
    }

    #[test]
    fn parses_escapes() {
        let out = lex(br#""a\n\x41""#);
        assert_eq!(out.tokens[0].kind, TokenKind::Str(b"a\nA".to_vec()));
    }
}
