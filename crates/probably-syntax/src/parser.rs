//! Deterministic, error-tolerant recursive-descent parser.
//!
//! The parser never fails.  Missing syntax is represented in the AST and
//! recorded as a costed repair; unrecognized tokens are skipped with their
//! spans preserved.  Keyword typos are recognized here because they affect
//! parsing structure.  Identifier typos are resolved later, with scope
//! information available.

use crate::ast::*;
use crate::diagnostic::{similarity_cost, Repair, RepairKind, Span, Warning};
use crate::lexer::{lex, LexOutput};
use crate::token::{Token, TokenKind};

pub struct ParseOutput {
    pub program: Program,
    pub repairs: Vec<Repair>,
    pub warnings: Vec<Warning>,
    pub unknown_bytes: usize,
    pub token_count: usize,
    pub lex_repairs: usize,
    pub limited: bool,
}

pub fn parse(bytes: &[u8]) -> ParseOutput {
    parse_with_tokens(bytes).0
}

/// Retain the original lexer output for source-backed recovery alternatives.
pub fn parse_with_tokens(bytes: &[u8]) -> (ParseOutput, Vec<Token>) {
    let LexOutput {
        tokens,
        repairs: lex_repairs,
        unknown_bytes,
    } = lex(bytes);
    let token_count = tokens.len().saturating_sub(1);
    let mut parser = Parser {
        tokens,
        pos: 0,
        repairs: lex_repairs.clone(),
        warnings: Vec::new(),
        nesting: 0,
        limited: false,
    };
    let program = parser.parse_program();
    let output = ParseOutput {
        program,
        repairs: parser.repairs,
        warnings: parser.warnings,
        unknown_bytes,
        limited: parser.limited,
        token_count,
        lex_repairs: lex_repairs.len(),
    };
    (output, parser.tokens)
}

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    repairs: Vec<Repair>,
    warnings: Vec<Warning>,
    nesting: usize,
    limited: bool,
}

impl Parser {
    fn reach_limit(&mut self) {
        if !self.limited {
            self.warnings
                .push(Warning::new("parser nesting limit reached", self.span()));
            self.limited = true;
        }
        self.pos = self.tokens.len() - 1;
    }

    fn nested<T>(
        &mut self,
        parse: impl FnOnce(&mut Self) -> T,
        fallback: impl FnOnce(Span) -> T,
    ) -> T {
        if self.nesting >= 32 {
            let span = self.span();
            self.reach_limit();
            return fallback(span);
        }
        self.nesting += 1;
        let value = parse(self);
        self.nesting -= 1;
        value
    }

    fn extend_chain(&mut self, links: &mut usize) -> bool {
        *links += 1;
        if *links > 64 {
            self.reach_limit();
            return false;
        }
        true
    }

    fn kind(&self) -> &TokenKind {
        &self.tokens[self.pos].kind
    }

    fn at(&self, kind: &TokenKind) -> bool {
        self.kind() == kind
    }

    fn span(&self) -> Span {
        self.tokens[self.pos].span
    }

    fn at_eof(&self) -> bool {
        matches!(self.kind(), TokenKind::Eof)
    }

    fn advance(&mut self) -> Token {
        let t = self.tokens[self.pos].clone();
        if self.pos + 1 < self.tokens.len() {
            self.pos += 1;
        }
        t
    }

    fn eat(&mut self, kind: &TokenKind) -> bool {
        if self.at(kind) {
            self.advance();
            true
        } else {
            false
        }
    }

    fn eat_semicolons(&mut self) {
        while self.eat(&TokenKind::Semicolon) {}
    }

    fn near_keyword(&self, kind: &TokenKind) -> Option<(String, u32)> {
        let expected = kind.keyword_text()?;
        if let TokenKind::Identifier(text) = self.kind() {
            // Short identifiers such as `i`, `n` or `x` are ordinary loop and
            // value names, not misspelled keywords.  Requiring at least three
            // characters keeps canonical programs from being reinterpreted.
            if text.chars().count() < 3 {
                return None;
            }
            // An identifier directly followed by an assignment, call, field
            // access or index is unambiguously an expression, even if it is
            // spelled close to a keyword (for example a variable named `iff`).
            if self.identifier_continues_expression() {
                return None;
            }
            similarity_cost(text, expected).map(|cost| (text.clone(), cost))
        } else {
            None
        }
    }

    fn identifier_continues_expression(&self) -> bool {
        matches!(
            self.tokens.get(self.pos + 1).map(|t| &t.kind),
            Some(
                TokenKind::Eq
                    | TokenKind::PlusEq
                    | TokenKind::MinusEq
                    | TokenKind::StarEq
                    | TokenKind::SlashEq
                    | TokenKind::PercentEq
                    | TokenKind::LParen
                    | TokenKind::Dot
                    | TokenKind::LBracket
            )
        )
    }

    fn at_or_near_keyword(&self, kind: &TokenKind) -> bool {
        self.at(kind) || self.near_keyword(kind).is_some()
    }

    fn eat_keyword(&mut self, kind: TokenKind) -> bool {
        if self.at(&kind) {
            self.advance();
            return true;
        }
        if let Some((text, cost)) = self.near_keyword(&kind) {
            let expected = kind.keyword_text().unwrap_or("keyword");
            let span = self.span();
            self.repairs.push(
                Repair::new(
                    RepairKind::CorrectKeyword,
                    cost,
                    format!("interpreted `{text}` as keyword `{expected}`"),
                    span,
                )
                .with_replacement(expected),
            );
            self.advance();
            return true;
        }
        false
    }

    fn at_fn_alias(&self) -> bool {
        matches!(
            self.kind(),
            TokenKind::Identifier(name)
                if matches!(name.as_str(), "def" | "func" | "function" | "fun")
        )
    }

    fn eat_fn_prefix(&mut self) -> bool {
        if self.eat_keyword(TokenKind::KwFn) {
            return true;
        }
        if self.at_fn_alias() {
            let text = match self.kind() {
                TokenKind::Identifier(name) => name.clone(),
                _ => unreachable!(),
            };
            let span = self.span();
            self.repairs.push(
                Repair::new(
                    RepairKind::CorrectKeyword,
                    1,
                    format!("interpreted `{text}` as keyword `fn`"),
                    span,
                )
                .with_replacement("fn"),
            );
            self.advance();
            return true;
        }
        false
    }

    fn insert_repair(
        &mut self,
        kind: RepairKind,
        cost: u32,
        message: impl Into<String>,
        text: &str,
    ) {
        let span = Span::empty(self.span().start);
        self.repairs
            .push(Repair::new(kind, cost, message, span).with_replacement(text.to_string()));
    }

    fn expect(&mut self, kind: TokenKind, text: &str, context: &str) -> bool {
        if self.eat(&kind) {
            true
        } else {
            let message = format!("inserted missing `{text}` {context}");
            self.insert_repair(RepairKind::InsertDelimiter, 1, message, text);
            false
        }
    }

    fn ignore_unknown_run(&mut self) -> usize {
        let start = self.span();
        let mut end = start;
        let mut total = 0usize;
        while let TokenKind::Unknown(bytes) = self.kind() {
            total += bytes.len();
            end = self.span();
            self.advance();
        }
        if total > 0 {
            self.repairs.push(
                Repair::new(
                    RepairKind::IgnoreBytes,
                    1,
                    format!("ignored {total} byte(s) that had no textual interpretation"),
                    start.merge(end),
                )
                .with_replacement(""),
            );
        }
        total
    }

    // ---------------------------------------------------------------- items

    fn parse_program(&mut self) -> Program {
        let start = self.span();
        let mut items = Vec::new();
        let mut script_stmts: Vec<Stmt> = Vec::new();
        let mut script_start = None;
        loop {
            self.eat_semicolons();
            if self.at_eof() {
                break;
            }
            if matches!(self.kind(), TokenKind::Unknown(_)) {
                self.ignore_unknown_run();
                continue;
            }
            if self.at_or_near_keyword(&TokenKind::KwFn) || self.at_fn_alias() {
                let f = self.parse_function();
                items.push(Item::Function(f));
                continue;
            }
            if self.at_or_near_keyword(&TokenKind::KwStruct) {
                items.push(Item::Struct(self.parse_struct()));
                continue;
            }
            if self.at_or_near_keyword(&TokenKind::KwImpl) {
                items.push(Item::Impl(self.parse_impl()));
                continue;
            }
            if script_start.is_none() {
                script_start = Some(self.span());
            }
            let before = self.pos;
            if let Some(stmt) = self.parse_stmt() {
                if !matches!(stmt, Stmt::Empty(_)) {
                    script_stmts.push(stmt);
                }
            }
            if self.pos == before {
                // Ensure progress even for pathological token streams.
                self.advance();
            }
        }
        let end = self.span();
        if !script_stmts.is_empty() {
            let span = script_start.unwrap_or(start).merge(end);
            self.repairs.push(Repair::new(
                RepairKind::SynthesizeEntryPoint,
                3,
                "wrapped top-level statements in a synthesized `main` function",
                span,
            ));
            items.push(Item::Function(FunctionDecl {
                name: "main".to_string(),
                name_span: span,
                params: Vec::new(),
                ret: None,
                body: Block {
                    stmts: script_stmts,
                    tail: None,
                    span,
                },
                span,
                file: None,
                synthesized: true,
            }));
        }
        Program::new(items, start.merge(end))
    }

    fn parse_function(&mut self) -> FunctionDecl {
        let start = self.span();
        if !self.eat_fn_prefix() {
            // Caller checked; defensive.
            self.advance();
        }
        let (name, name_span) = self.parse_name("anonymous");
        let mut params = Vec::new();
        if self.at(&TokenKind::LParen) {
            params = self.parse_params();
        } else {
            let message = "inserted missing parameter list `()`";
            self.insert_repair(RepairKind::InsertDelimiter, 1, message, "()");
        }
        let ret = if self.eat(&TokenKind::Arrow) {
            self.parse_type_opt()
        } else {
            None
        };
        let body = if self.at(&TokenKind::LBrace) {
            self.parse_block()
        } else {
            self.insert_repair(
                RepairKind::InsertDelimiter,
                1,
                "inserted missing `{` before function body",
                "{",
            );
            let body = self.parse_single_statement_block();
            if !self.at(&TokenKind::RBrace) {
                self.insert_repair(
                    RepairKind::InsertDelimiter,
                    1,
                    "inserted missing `}` after function body",
                    "}",
                );
            } else {
                self.advance();
            }
            body
        };
        let span = start.merge(body.span);
        FunctionDecl {
            name,
            name_span,
            params,
            ret,
            body,
            span,
            file: None,
            synthesized: false,
        }
    }

    fn parse_name(&mut self, fallback: &str) -> (String, Span) {
        match self.kind().clone() {
            TokenKind::Identifier(name) => {
                let span = self.span();
                self.advance();
                (name, span)
            }
            TokenKind::KwSelf => {
                let span = self.span();
                self.advance();
                ("self".to_string(), span)
            }
            other => {
                let span = self.span();
                let message = format!(
                    "expected a name, found {}; using `{fallback}`",
                    other.describe()
                );
                self.repairs
                    .push(Repair::new(RepairKind::InsertExpression, 2, message, span));
                if !matches!(
                    other,
                    TokenKind::LBrace | TokenKind::RParen | TokenKind::Eof
                ) {
                    self.advance();
                }
                (fallback.to_string(), span)
            }
        }
    }

    fn parse_params(&mut self) -> Vec<Param> {
        self.expect(TokenKind::LParen, "(", "before parameter list");
        let mut params = Vec::new();
        loop {
            if self.at(&TokenKind::RParen) {
                self.advance();
                break;
            }
            if self.at_eof() || self.at(&TokenKind::LBrace) || self.at(&TokenKind::RBrace) {
                self.insert_repair(
                    RepairKind::InsertDelimiter,
                    1,
                    "inserted missing `)` after parameter list",
                    ")",
                );
                break;
            }
            if self.at(&TokenKind::Comma) {
                self.advance();
                continue;
            }
            let p_start = self.span();
            let is_self = matches!(self.kind(), TokenKind::KwSelf);
            let (name, name_span) = if is_self {
                let s = self.span();
                self.advance();
                ("self".to_string(), s)
            } else {
                self.parse_name("arg")
            };
            let ty = if self.eat(&TokenKind::Colon) {
                self.parse_type_opt()
            } else {
                None
            };
            let span = p_start.merge(name_span);
            params.push(Param {
                name,
                name_span,
                ty,
                is_self,
                span,
            });
            if self.eat(&TokenKind::Comma) {
                continue;
            }
            if self.at(&TokenKind::RParen) {
                self.advance();
                break;
            }
            if self.at(&TokenKind::LBrace) || self.at_eof() {
                self.insert_repair(
                    RepairKind::InsertDelimiter,
                    1,
                    "inserted missing `)` after parameter list",
                    ")",
                );
                break;
            }
            if self.starts_expr() {
                let span = Span::empty(self.span().start);
                self.repairs.push(
                    Repair::new(
                        RepairKind::InsertDelimiter,
                        1,
                        "inserted missing `,` between parameters",
                        span,
                    )
                    .with_replacement(","),
                );
                continue;
            }
            // Junk token: discard and continue.
            let span = self.span();
            self.repairs.push(
                Repair::new(
                    RepairKind::RemoveToken,
                    1,
                    format!("discarded {} in parameter list", self.kind().describe()),
                    span,
                )
                .with_replacement(""),
            );
            self.advance();
        }
        params
    }

    fn parse_type_opt(&mut self) -> Option<TypeExpr> {
        self.nested(Self::parse_type_opt_inner, |_| None)
    }

    fn parse_type_opt_inner(&mut self) -> Option<TypeExpr> {
        match self.kind().clone() {
            TokenKind::Identifier(name) => {
                let span = self.span();
                self.advance();
                Some(TypeExpr::Named(name, span))
            }
            TokenKind::LBracket => {
                let start = self.span();
                self.advance();
                let inner = self.parse_type_opt().unwrap_or(TypeExpr::Named(
                    "int".to_string(),
                    Span::empty(self.span().start),
                ));
                let end = self.span();
                self.expect(TokenKind::RBracket, "]", "after array element type");
                Some(TypeExpr::Array(Box::new(inner), start.merge(end)))
            }
            other => {
                let span = self.span();
                self.repairs.push(Repair::new(
                    RepairKind::InferType,
                    1,
                    format!(
                        "expected a type, found {}; type will be inferred",
                        other.describe()
                    ),
                    span,
                ));
                if other.starts_expr() {
                    self.advance();
                }
                None
            }
        }
    }

    fn parse_struct(&mut self) -> StructDecl {
        let start = self.span();
        self.eat_keyword(TokenKind::KwStruct);
        let (name, _) = self.parse_name("Anonymous");
        let mut fields = Vec::new();
        if self.at(&TokenKind::LBrace) {
            self.advance();
            loop {
                if self.at(&TokenKind::RBrace) {
                    self.advance();
                    break;
                }
                if self.at_eof() {
                    self.insert_repair(
                        RepairKind::InsertDelimiter,
                        1,
                        "inserted missing `}` after struct",
                        "}",
                    );
                    break;
                }
                if self.eat(&TokenKind::Comma) || self.eat(&TokenKind::Semicolon) {
                    continue;
                }
                if let TokenKind::Identifier(field) = self.kind().clone() {
                    let fspan = self.span();
                    self.advance();
                    let ty = if self.eat(&TokenKind::Colon) {
                        self.parse_type_opt()
                    } else {
                        None
                    };
                    fields.push((field, ty, fspan));
                } else {
                    self.advance();
                }
            }
        } else {
            self.insert_repair(
                RepairKind::InsertDelimiter,
                1,
                "inserted missing `{` before struct body",
                "{",
            );
        }
        let span = start.merge(self.span());
        StructDecl {
            name,
            fields,
            span,
            file: None,
        }
    }

    fn parse_impl(&mut self) -> ImplDecl {
        let start = self.span();
        self.eat_keyword(TokenKind::KwImpl);
        let (target, _) = self.parse_name("Anonymous");
        let mut methods = Vec::new();
        if self.at(&TokenKind::LBrace) {
            self.advance();
            loop {
                self.eat_semicolons();
                if self.at(&TokenKind::RBrace) {
                    self.advance();
                    break;
                }
                if self.at_eof() {
                    self.insert_repair(
                        RepairKind::InsertDelimiter,
                        1,
                        "inserted missing `}` after impl",
                        "}",
                    );
                    break;
                }
                if self.at_or_near_keyword(&TokenKind::KwFn) {
                    methods.push(self.parse_function());
                } else {
                    self.advance();
                }
            }
        } else {
            self.insert_repair(
                RepairKind::InsertDelimiter,
                1,
                "inserted missing `{` before impl body",
                "{",
            );
        }
        let span = start.merge(self.span());
        ImplDecl {
            target,
            methods,
            span,
            file: None,
        }
    }

    // ------------------------------------------------------------ statements

    fn parse_block(&mut self) -> Block {
        let start = self.span();
        self.expect(TokenKind::LBrace, "{", "before block");
        let mut stmts = Vec::new();
        loop {
            self.eat_semicolons();
            if self.at(&TokenKind::RBrace) {
                self.advance();
                break;
            }
            if self.at_eof() {
                self.insert_repair(
                    RepairKind::InsertDelimiter,
                    1,
                    "inserted missing `}` at end of file",
                    "}",
                );
                break;
            }
            // A declaration keyword at statement position almost certainly
            // means the current block was never closed.
            if self.at_or_near_keyword(&TokenKind::KwFn)
                || self.at_or_near_keyword(&TokenKind::KwStruct)
                || self.at_or_near_keyword(&TokenKind::KwImpl)
            {
                self.insert_repair(
                    RepairKind::InsertDelimiter,
                    1,
                    "inserted missing `}` before next declaration",
                    "}",
                );
                break;
            }
            let before = self.pos;
            if let Some(stmt) = self.parse_stmt() {
                if !matches!(stmt, Stmt::Empty(_)) {
                    stmts.push(stmt);
                }
            }
            if self.pos == before {
                self.advance();
            }
        }
        let end = self.span();
        let mut block = Block {
            stmts,
            tail: None,
            span: start.merge(end),
        };
        // A final expression without a semicolon is the block's value.
        if let Some(Stmt::Expr {
            semicolon: false, ..
        }) = block.stmts.last()
        {
            if let Stmt::Expr { expr, .. } = block.stmts.pop().unwrap() {
                block.tail = Some(Box::new(expr));
            }
        }
        block
    }

    fn parse_single_statement_block(&mut self) -> Block {
        let start = self.span();
        if self.at(&TokenKind::LBrace) {
            return self.parse_block();
        }
        let mut stmts = Vec::new();
        if self.starts_statement() || self.starts_expr() {
            if let Some(stmt) = self.parse_stmt() {
                stmts.push(stmt);
            }
        } else {
            let span = self.span();
            self.repairs.push(Repair::new(
                RepairKind::InsertExpression,
                2,
                "synthesized an empty block",
                span,
            ));
        }
        self.insert_repair(
            RepairKind::InsertDelimiter,
            1,
            "inserted missing `{` before block",
            "{",
        );
        Block {
            stmts,
            tail: None,
            span: start.merge(self.span()),
        }
    }

    fn starts_statement(&self) -> bool {
        if self.kind().starts_statement() || self.at_fn_alias() {
            return true;
        }
        for kw in [
            TokenKind::KwLet,
            TokenKind::KwIf,
            TokenKind::KwFor,
            TokenKind::KwWhile,
            TokenKind::KwReturn,
            TokenKind::KwBreak,
            TokenKind::KwContinue,
        ] {
            if self.near_keyword(&kw).is_some() {
                return true;
            }
        }
        false
    }

    fn starts_expr(&self) -> bool {
        self.kind().starts_expr() || matches!(self.kind(), TokenKind::KwTrue | TokenKind::KwFalse)
    }

    fn parse_stmt(&mut self) -> Option<Stmt> {
        self.nested(Self::parse_stmt_inner, |_| None)
    }

    fn parse_stmt_inner(&mut self) -> Option<Stmt> {
        self.eat_semicolons();
        if self.at_eof() {
            return None;
        }
        if let TokenKind::Unknown(_) = self.kind() {
            self.ignore_unknown_run();
            return Some(Stmt::Empty(self.span()));
        }
        if self.at_or_near_keyword(&TokenKind::KwLet) {
            return Some(self.parse_let());
        }
        if self.at_or_near_keyword(&TokenKind::KwIf) {
            return Some(Stmt::If(self.parse_if()));
        }
        if self.at_or_near_keyword(&TokenKind::KwFor) {
            return Some(self.parse_for());
        }
        if self.at_or_near_keyword(&TokenKind::KwWhile) {
            return Some(self.parse_while());
        }
        if self.at_or_near_keyword(&TokenKind::KwReturn) {
            return Some(self.parse_return());
        }
        if self.at_or_near_keyword(&TokenKind::KwBreak) {
            let span = self.span();
            self.eat_keyword(TokenKind::KwBreak);
            return Some(Stmt::Break(span));
        }
        if self.at_or_near_keyword(&TokenKind::KwContinue) {
            let span = self.span();
            self.eat_keyword(TokenKind::KwContinue);
            return Some(Stmt::Continue(span));
        }
        if self.at_or_near_keyword(&TokenKind::KwElse) {
            let span = self.span();
            self.eat_keyword(TokenKind::KwElse);
            self.repairs.push(Repair::new(
                RepairKind::RemoveToken,
                1,
                "discarded an `else` without a matching `if`",
                span,
            ));
            return Some(Stmt::Empty(span));
        }
        if self.at(&TokenKind::LBrace) {
            return Some(Stmt::Block(self.parse_block()));
        }
        let expr = self.parse_expr();
        let semicolon = self.eat(&TokenKind::Semicolon);
        Some(Stmt::Expr { expr, semicolon })
    }

    fn parse_let(&mut self) -> Stmt {
        let start = self.span();
        self.eat_keyword(TokenKind::KwLet);
        let mutable = self.eat_keyword(TokenKind::KwMut);
        let (name, name_span) = self.parse_name("value");
        let ty = if self.eat(&TokenKind::Colon) {
            self.parse_type_opt()
        } else {
            None
        };
        let mut value = None;
        if self.eat(&TokenKind::Eq) {
            value = Some(self.parse_expr());
        } else if self.starts_expr() {
            let span = Span::empty(self.span().start);
            self.repairs.push(
                Repair::new(
                    RepairKind::InsertOperator,
                    1,
                    "inserted missing `=` in let declaration",
                    span,
                )
                .with_replacement("="),
            );
            value = Some(self.parse_expr());
        }
        let span = start.merge(self.span());
        Stmt::Let {
            mutable,
            name,
            name_span,
            ty,
            value,
            span,
        }
    }

    fn parse_if(&mut self) -> IfStmt {
        self.nested(Self::parse_if_inner, |span| IfStmt {
            cond: Expr::Unit(span),
            then_block: Block {
                stmts: Vec::new(),
                tail: None,
                span,
            },
            else_branch: None,
            span,
        })
    }

    fn parse_if_inner(&mut self) -> IfStmt {
        let start = self.span();
        self.eat_keyword(TokenKind::KwIf);
        let cond = self.parse_expr();
        let then_block = if self.at(&TokenKind::LBrace) {
            self.parse_block()
        } else {
            self.parse_single_statement_block()
        };
        let else_branch = if self.at_or_near_keyword(&TokenKind::KwElse) {
            self.eat_keyword(TokenKind::KwElse);
            if self.at_or_near_keyword(&TokenKind::KwIf) {
                Some(ElseBranch::If(Box::new(self.parse_if())))
            } else if self.at(&TokenKind::LBrace) {
                Some(ElseBranch::Block(self.parse_block()))
            } else {
                Some(ElseBranch::Block(self.parse_single_statement_block()))
            }
        } else {
            None
        };
        let span = start.merge(self.span());
        IfStmt {
            cond,
            then_block,
            else_branch,
            span,
        }
    }

    fn parse_for(&mut self) -> Stmt {
        let start = self.span();
        self.eat_keyword(TokenKind::KwFor);
        let (var, var_span) = self.parse_name("i");
        if !self.eat_keyword(TokenKind::KwIn) {
            if self.starts_expr() {
                let span = Span::empty(self.span().start);
                self.repairs.push(
                    Repair::new(
                        RepairKind::InsertOperator,
                        1,
                        "inserted missing `in` in for loop",
                        span,
                    )
                    .with_replacement("in"),
                );
            } else {
                let span = Span::empty(self.span().start);
                self.repairs.push(Repair::new(
                    RepairKind::InsertExpression,
                    2,
                    "synthesized an empty range for for loop",
                    span,
                ));
            }
        }
        let iter = if self.starts_expr() || self.at(&TokenKind::DotDot) {
            self.parse_expr()
        } else {
            Expr::Range {
                start: None,
                end: None,
                span: self.span(),
            }
        };
        if self.at(&TokenKind::Colon) {
            let span = self.span();
            self.advance();
            self.repairs.push(Repair::new(
                RepairKind::CorrectKeyword,
                1,
                "interpreted `:` as the start of a function body",
                span,
            ));
        }
        let body = if self.at(&TokenKind::LBrace) {
            self.parse_block()
        } else {
            self.parse_single_statement_block()
        };
        let span = start.merge(body.span);
        Stmt::For {
            var,
            var_span,
            iter,
            body,
            span,
        }
    }

    fn parse_while(&mut self) -> Stmt {
        let start = self.span();
        self.eat_keyword(TokenKind::KwWhile);
        let cond = self.parse_expr();
        let body = if self.at(&TokenKind::LBrace) {
            self.parse_block()
        } else {
            self.parse_single_statement_block()
        };
        let span = start.merge(body.span);
        Stmt::While { cond, body, span }
    }

    fn parse_return(&mut self) -> Stmt {
        let start = self.span();
        self.eat_keyword(TokenKind::KwReturn);
        let value = if self.at(&TokenKind::Semicolon)
            || self.at(&TokenKind::RBrace)
            || self.at_eof()
            || self.starts_statement()
        {
            None
        } else if self.starts_expr() {
            Some(self.parse_expr())
        } else {
            None
        };
        let span = start.merge(self.span());
        Stmt::Return { value, span }
    }

    // ----------------------------------------------------------- expressions

    fn parse_expr(&mut self) -> Expr {
        self.parse_assignment()
    }

    fn parse_assignment(&mut self) -> Expr {
        self.nested(Self::parse_assignment_inner, Expr::Unit)
    }

    fn parse_assignment_inner(&mut self) -> Expr {
        let lhs = self.parse_range();
        let op = match self.kind() {
            TokenKind::Eq => Some(AssignOp::Assign),
            TokenKind::PlusEq => Some(AssignOp::Add),
            TokenKind::MinusEq => Some(AssignOp::Sub),
            TokenKind::StarEq => Some(AssignOp::Mul),
            TokenKind::SlashEq => Some(AssignOp::Div),
            TokenKind::PercentEq => Some(AssignOp::Rem),
            _ => None,
        };
        if let Some(op) = op {
            self.advance();
            let rhs = self.parse_assignment();
            let span = lhs.span().merge(rhs.span());
            return Expr::Assign {
                op,
                target: Box::new(lhs),
                value: Box::new(rhs),
                span,
            };
        }
        lhs
    }

    fn parse_range(&mut self) -> Expr {
        if self.at(&TokenKind::DotDot) {
            let start_span = self.span();
            self.advance();
            let end = if self.starts_expr() {
                Some(Box::new(self.parse_or()))
            } else {
                None
            };
            let span = start_span.merge(end.as_ref().map(|e| e.span()).unwrap_or(start_span));
            return Expr::Range {
                start: None,
                end,
                span,
            };
        }
        let start = self.parse_or();
        if self.at(&TokenKind::DotDot) {
            self.advance();
            let end = if self.starts_expr() {
                Some(Box::new(self.parse_or()))
            } else {
                None
            };
            let span = start
                .span()
                .merge(end.as_ref().map(|e| e.span()).unwrap_or(start.span()));
            return Expr::Range {
                start: Some(Box::new(start)),
                end,
                span,
            };
        }
        start
    }

    fn parse_or(&mut self) -> Expr {
        let mut lhs = self.parse_and();
        let mut links = 0;
        while self.eat(&TokenKind::OrOr) {
            if !self.extend_chain(&mut links) {
                break;
            }
            let rhs = self.parse_and();
            lhs = Expr::binary(BinOp::Or, lhs, rhs);
        }
        lhs
    }

    fn parse_and(&mut self) -> Expr {
        let mut lhs = self.parse_comparison();
        let mut links = 0;
        while self.eat(&TokenKind::AndAnd) {
            if !self.extend_chain(&mut links) {
                break;
            }
            let rhs = self.parse_comparison();
            lhs = Expr::binary(BinOp::And, lhs, rhs);
        }
        lhs
    }

    fn parse_comparison(&mut self) -> Expr {
        let mut lhs = self.parse_additive();
        let mut links = 0;
        loop {
            let op = match self.kind() {
                TokenKind::EqEq => BinOp::Eq,
                TokenKind::NotEq => BinOp::Ne,
                TokenKind::Lt => BinOp::Lt,
                TokenKind::Le => BinOp::Le,
                TokenKind::Gt => BinOp::Gt,
                TokenKind::Ge => BinOp::Ge,
                _ => break,
            };
            if !self.extend_chain(&mut links) {
                break;
            }
            self.advance();
            let rhs = self.parse_additive();
            lhs = Expr::binary(op, lhs, rhs);
        }
        lhs
    }

    fn parse_additive(&mut self) -> Expr {
        let mut lhs = self.parse_multiplicative();
        let mut links = 0;
        loop {
            let op = match self.kind() {
                TokenKind::Plus => BinOp::Add,
                TokenKind::Minus => BinOp::Sub,
                _ => break,
            };
            if !self.extend_chain(&mut links) {
                break;
            }
            self.advance();
            let rhs = self.parse_multiplicative();
            lhs = Expr::binary(op, lhs, rhs);
        }
        lhs
    }

    fn parse_multiplicative(&mut self) -> Expr {
        let mut lhs = self.parse_unary();
        let mut links = 0;
        loop {
            let op = match self.kind() {
                TokenKind::Star => BinOp::Mul,
                TokenKind::Slash => BinOp::Div,
                TokenKind::Percent => BinOp::Rem,
                _ => break,
            };
            if !self.extend_chain(&mut links) {
                break;
            }
            self.advance();
            let rhs = self.parse_unary();
            lhs = Expr::binary(op, lhs, rhs);
        }
        lhs
    }

    fn parse_unary(&mut self) -> Expr {
        self.nested(Self::parse_unary_inner, Expr::Unit)
    }

    fn parse_unary_inner(&mut self) -> Expr {
        let op = match self.kind() {
            TokenKind::Minus => Some(UnOp::Neg),
            TokenKind::Bang => Some(UnOp::Not),
            TokenKind::Plus => {
                // Unary plus is accepted as a no-op.
                self.advance();
                return self.parse_unary();
            }
            _ => None,
        };
        if let Some(op) = op {
            let start = self.span();
            self.advance();
            let expr = self.parse_unary();
            let span = start.merge(expr.span());
            return Expr::Unary {
                op,
                expr: Box::new(expr),
                span,
            };
        }
        self.parse_postfix()
    }

    fn parse_postfix(&mut self) -> Expr {
        let mut expr = self.parse_primary();
        let mut links = 0;
        loop {
            if !self.extend_chain(&mut links) {
                break;
            }
            match self.kind() {
                TokenKind::LParen => {
                    let start = expr.span();
                    self.advance();
                    let mut args = Vec::new();
                    loop {
                        if self.at(&TokenKind::RParen) {
                            self.advance();
                            break;
                        }
                        if self.at_eof()
                            || self.at(&TokenKind::LBrace)
                            || self.at(&TokenKind::RBrace)
                            || self.at(&TokenKind::LBracket)
                        {
                            self.insert_repair(
                                RepairKind::InsertDelimiter,
                                1,
                                "inserted missing `)` after call arguments",
                                ")",
                            );
                            break;
                        }
                        if self.at(&TokenKind::Comma) {
                            self.advance();
                            continue;
                        }
                        if self.starts_expr() {
                            args.push(self.parse_expr());
                            if self.eat(&TokenKind::Comma) {
                                continue;
                            }
                            if self.at(&TokenKind::RParen) {
                                self.advance();
                                break;
                            }
                            if self.at(&TokenKind::LBrace)
                                || self.at(&TokenKind::RBrace)
                                || self.at_eof()
                            {
                                self.insert_repair(
                                    RepairKind::InsertDelimiter,
                                    1,
                                    "inserted missing `)` after call arguments",
                                    ")",
                                );
                                break;
                            }
                            if self.starts_expr() {
                                let span = Span::empty(self.span().start);
                                self.repairs.push(
                                    Repair::new(
                                        RepairKind::InsertDelimiter,
                                        1,
                                        "inserted missing `,` between arguments",
                                        span,
                                    )
                                    .with_replacement(","),
                                );
                                continue;
                            }
                        }
                        let span = self.span();
                        self.repairs.push(
                            Repair::new(
                                RepairKind::RemoveToken,
                                1,
                                format!("discarded {} in call", self.kind().describe()),
                                span,
                            )
                            .with_replacement(""),
                        );
                        self.advance();
                    }
                    let span = start.merge(self.span());
                    expr = Expr::Call {
                        callee: Box::new(expr),
                        args,
                        span,
                    };
                }
                TokenKind::LBracket => {
                    let start = expr.span();
                    self.advance();
                    let mut index = Expr::Unit(Span::empty(self.span().start));
                    if !self.at(&TokenKind::RBracket) {
                        index = self.parse_expr();
                    }
                    self.expect(TokenKind::RBracket, "]", "after index expression");
                    let span = start.merge(self.span());
                    expr = Expr::Index {
                        base: Box::new(expr),
                        index: Box::new(index),
                        span,
                    };
                }
                TokenKind::Dot => {
                    let start = expr.span();
                    self.advance();
                    if let TokenKind::Identifier(name) = self.kind().clone() {
                        let name_span = self.span();
                        self.advance();
                        let span = start.merge(name_span);
                        expr = Expr::Field {
                            base: Box::new(expr),
                            name,
                            name_span,
                            span,
                        };
                    } else {
                        self.insert_repair(
                            RepairKind::InsertExpression,
                            1,
                            "inserted field name `value` after `.`",
                            "value",
                        );
                        let span = start.merge(self.span());
                        expr = Expr::Field {
                            base: Box::new(expr),
                            name: "value".to_string(),
                            name_span: span,
                            span,
                        };
                    }
                }
                _ => break,
            }
        }
        expr
    }

    fn parse_primary(&mut self) -> Expr {
        let span = self.span();
        match self.kind().clone() {
            TokenKind::Int(v) => {
                self.advance();
                Expr::Int(v, span)
            }
            TokenKind::Float(v) => {
                self.advance();
                Expr::Float(v, span)
            }
            TokenKind::Bool(v) => {
                self.advance();
                Expr::Bool(v, span)
            }
            TokenKind::KwTrue => {
                self.advance();
                Expr::Bool(true, span)
            }
            TokenKind::KwFalse => {
                self.advance();
                Expr::Bool(false, span)
            }
            TokenKind::Str(bytes) => {
                self.advance();
                Expr::Str(bytes, span)
            }
            TokenKind::Identifier(name) => {
                self.advance();
                Expr::Ident(name, span)
            }
            TokenKind::KwSelf => {
                self.advance();
                Expr::Ident("self".to_string(), span)
            }
            TokenKind::LParen => {
                self.advance();
                if self.at(&TokenKind::RParen) {
                    let end = self.span();
                    self.advance();
                    return Expr::Unit(span.merge(end));
                }
                let inner = self.parse_expr();
                let end = self.span();
                self.expect(TokenKind::RParen, ")", "after parenthesized expression");
                Expr::Paren(Box::new(inner), span.merge(end))
            }
            TokenKind::LBracket => {
                self.advance();
                let mut elems = Vec::new();
                loop {
                    if self.at(&TokenKind::RBracket) {
                        self.advance();
                        break;
                    }
                    if self.at_eof() {
                        self.insert_repair(
                            RepairKind::InsertDelimiter,
                            1,
                            "inserted missing `]` at end of file",
                            "]",
                        );
                        break;
                    }
                    if self.at(&TokenKind::Comma) {
                        self.advance();
                        continue;
                    }
                    if self.starts_statement()
                        || self.at(&TokenKind::RBrace)
                        || self.at(&TokenKind::LParen)
                    {
                        self.insert_repair(
                            RepairKind::InsertDelimiter,
                            1,
                            "inserted missing `]` after array literal",
                            "]",
                        );
                        break;
                    }
                    if self.starts_expr() {
                        elems.push(self.parse_expr());
                        if self.eat(&TokenKind::Comma) {
                            continue;
                        }
                        if self.at(&TokenKind::RBracket) {
                            self.advance();
                            break;
                        }
                        if self.starts_statement() || self.at(&TokenKind::RBrace) || self.at_eof() {
                            self.insert_repair(
                                RepairKind::InsertDelimiter,
                                1,
                                "inserted missing `]` after array literal",
                                "]",
                            );
                            break;
                        }
                        if self.starts_expr() {
                            let span = Span::empty(self.span().start);
                            self.repairs.push(
                                Repair::new(
                                    RepairKind::InsertDelimiter,
                                    1,
                                    "inserted missing `,` between array elements",
                                    span,
                                )
                                .with_replacement(","),
                            );
                            continue;
                        }
                    }
                    let span = self.span();
                    self.repairs.push(
                        Repair::new(
                            RepairKind::RemoveToken,
                            1,
                            format!("discarded {} in array literal", self.kind().describe()),
                            span,
                        )
                        .with_replacement(""),
                    );
                    self.advance();
                }
                Expr::Array(elems, span.merge(self.span()))
            }
            TokenKind::Unknown(_) => {
                self.ignore_unknown_run();
                Expr::Unit(span)
            }
            TokenKind::KwIf => {
                // Statement-style conditional encountered in expression
                // position.  Parse it so the input is not lost, then use unit.
                let stmt = self.parse_if();
                let full = stmt.span;
                self.warnings.push(Warning::new(
                    "if-expression used where a value was expected; interpreted as a statement",
                    full,
                ));
                let _ = stmt;
                Expr::Unit(full)
            }
            other => {
                let message = format!(
                    "expected an expression, found {}; synthesized `()`",
                    other.describe()
                );
                self.repairs
                    .push(Repair::new(RepairKind::InsertExpression, 2, message, span));
                if !matches!(
                    other,
                    TokenKind::RBrace
                        | TokenKind::RParen
                        | TokenKind::RBracket
                        | TokenKind::Comma
                        | TokenKind::Semicolon
                        | TokenKind::Eof
                ) {
                    self.advance();
                }
                Expr::Unit(span)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fn_named<'a>(out: &'a ParseOutput, name: &str) -> &'a FunctionDecl {
        out.program
            .functions()
            .find(|f| f.name == name)
            .expect("function")
    }

    #[test]
    fn parses_hello_world() {
        let src = br#"
fn main() {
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
        assert!(out.repairs.is_empty(), "{:?}", out.repairs);
        let main = fn_named(&out, "main");
        assert_eq!(
            main.body.stmts.len() + usize::from(main.body.tail.is_some()),
            5
        );
    }

    #[test]
    fn recovers_missing_params_and_delimiters() {
        let src = br#"
fn main {
    let numbers = [1, 2, 3, 4
    for n in number {
        pritn(n * 2)
}
"#;
        let out = parse(src);
        assert!(out.program.functions().any(|f| f.name == "main"));
        assert!(out
            .repairs
            .iter()
            .any(|r| r.kind == RepairKind::InsertDelimiter));
    }

    #[test]
    fn parses_script_as_main() {
        let out = parse(b"print(1)\nprint(2)\n");
        assert!(out.program.functions().any(|f| f.name == "main"));
        assert!(out
            .repairs
            .iter()
            .any(|r| r.kind == RepairKind::SynthesizeEntryPoint));
    }

    #[test]
    fn short_identifiers_are_not_keyword_typos() {
        let src = br#"
fn main() {
    let mut n = 0
    for i in 0..10 {
        n += i
    }
    print(n)
}
"#;
        let out = parse(src);
        assert!(out.repairs.is_empty(), "{:?}", out.repairs);
    }

    #[test]
    fn keyword_like_variable_with_assignment_stays_an_identifier() {
        let src = br#"
fn main() {
    let mut iff = 1
    iff += 2
    print(iff)
}
"#;
        let out = parse(src);
        assert!(out.repairs.is_empty(), "{:?}", out.repairs);
    }
}
