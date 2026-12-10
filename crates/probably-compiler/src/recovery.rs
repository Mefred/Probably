//! A source-backed interpretation of indentation and unresolved statements.
//! Only a verified projection of this representation enters executable IR.
use crate::analyze::Candidate;
use crate::options::{Budget, CompileOptions};
use crate::result::{Interpretation, InterpretationKind};
use crate::structure::{Evidence, Origin, Region};
use probably_syntax::{parse, Span, Token, TokenKind};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt::Write;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecoveredStatement {
    pub region: Region,
    pub scope: Option<String>,
    pub indent: usize,
    pub spelling: String,
    pub unresolved: Vec<&'static str>,
    pub projected: bool,
    pub calls: Vec<RecoveredCall>,
    pub blocked_by: Option<WithheldDependency>,
    pub decision: Option<ProjectionDecision>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProjectionDecision {
    OmittedCall,
    ReconstructedArray,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WithheldDependency {
    pub name: String,
    pub definition: Region,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecoveredCall {
    pub callee: Region,
    pub receiver: Option<Region>,
    pub arguments: Vec<RecoveredArgument>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecoveredArgument {
    pub kind: ArgumentKind,
    pub value: Region,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ArgumentKind {
    Positional,
    Named(Region),
    Spread,
    NamedSpread,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Literal {
    pub region: Region,
    pub prefix: String,
    pub spelling: String,
    pub multiline: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Recovery {
    pub statements: Vec<RecoveredStatement>,
    pub literals: Vec<Literal>,
    /// Number of statements marked with at least one unresolved call.
    pub unresolved_calls: usize,
    pub unsupported_statements: usize,
    pub withheld_functions: usize,
    pub withheld_control: usize,
    pub projected_statements: usize,
}

fn region(span: Span) -> Region {
    Region {
        source: 0,
        bytes: span.start..span.end,
    }
}

struct Line<'a> {
    tokens: &'a [Token],
    span: Span,
    indent: usize,
}

fn lines<'a>(input: &[u8], tokens: &'a [Token]) -> Vec<Line<'a>> {
    let mut out = Vec::new();
    let mut first = 0;
    let mut depth = 0usize;
    let mut previous_end = 0;
    for (i, token) in tokens.iter().enumerate() {
        match token.kind {
            TokenKind::LParen | TokenKind::LBracket | TokenKind::LBrace => depth += 1,
            TokenKind::RParen | TokenKind::RBracket | TokenKind::RBrace => {
                depth = depth.saturating_sub(1)
            }
            _ => {}
        }
        let Some(next) = tokens.get(i + 1) else { break };
        if next.kind != TokenKind::Eof
            && (depth > 0 || !input[token.span.end..next.span.start].contains(&b'\n'))
        {
            continue;
        }
        let start = tokens[first].span.start;
        let line_start = input[previous_end..start]
            .iter()
            .rposition(|b| *b == b'\n')
            .map_or(previous_end, |p| previous_end + p + 1);
        let indent = input[line_start..start]
            .iter()
            .map(|b| if *b == b'\t' { 8 } else { 1 })
            .sum();
        out.push(Line {
            tokens: &tokens[first..=i],
            span: Span::new(start, token.span.end),
            indent,
        });
        previous_end = token.span.end;
        first = i + 1;
    }
    out
}

fn function_name<'a>(line: &Line<'a>) -> Option<&'a str> {
    match line.tokens {
        [keyword, Token {
            kind: TokenKind::Identifier(name),
            ..
        }, open, .., end]
            if (keyword.kind == TokenKind::KwFn
                || matches!(&keyword.kind, TokenKind::Identifier(word) if word == "def" || word == "function"))
                && open.kind == TokenKind::LParen
                && end.kind == TokenKind::Colon =>
        {
            Some(name)
        }
        _ => None,
    }
}

fn layout_header(line: &Line<'_>) -> bool {
    function_name(line).is_some()
        || (line
            .tokens
            .last()
            .is_some_and(|t| t.kind == TokenKind::Colon)
            && matches!(
                line.tokens[0].kind,
                TokenKind::KwIf | TokenKind::KwElse | TokenKind::KwFor | TokenKind::KwWhile
            ))
}

fn literal_prefix(spelling: &[u8]) -> &[u8] {
    let end = spelling
        .iter()
        .position(|b| matches!(b, b'"' | b'\''))
        .unwrap_or(0);
    &spelling[..end]
}

// A delimiter stack keeps commas inside nested calls and collections out
// of the enclosing argument list. Only closed calls become evidence.
fn recover_calls(line: &Line<'_>) -> Vec<RecoveredCall> {
    use TokenKind::*;
    struct Delimiter {
        close: TokenKind,
        call: Option<RecoveredCall>,
        next_argument: usize,
    }
    let tokens = line.tokens;
    let declaration = function_name(line).is_some();
    let mut stack: Vec<Delimiter> = Vec::new();
    let mut calls = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        if token.kind == Comma || stack.last().is_some_and(|frame| frame.close == token.kind) {
            if let Some(frame) = stack.last_mut() {
                if let Some(call) = &mut frame.call {
                    if frame.next_argument < index {
                        if let Some(argument) =
                            recover_argument(&tokens[frame.next_argument..index])
                        {
                            call.arguments.push(argument);
                        }
                    }
                }
                frame.next_argument = index + 1;
            }
            if token.kind != Comma {
                if let Some(call) = stack.pop().and_then(|frame| frame.call) {
                    calls.push(call);
                }
            }
            continue;
        }
        let close = match token.kind {
            LParen => RParen,
            LBracket => RBracket,
            LBrace => RBrace,
            RParen | RBracket | RBrace => {
                stack.clear();
                continue;
            }
            _ => continue,
        };
        let call = if token.kind == LParen && !(declaration && index == 2) {
            index.checked_sub(1).and_then(|last| {
                if !matches!(tokens[last].kind, Identifier(_)) {
                    return None;
                }
                let mut first = last;
                while first >= 2
                    && tokens[first - 1].kind == Dot
                    && matches!(tokens[first - 2].kind, Identifier(_))
                {
                    first -= 2;
                }
                Some(RecoveredCall {
                    callee: region(tokens[first].span.merge(tokens[last].span)),
                    receiver: (first < last)
                        .then(|| region(tokens[first].span.merge(tokens[last - 2].span))),
                    arguments: Vec::new(),
                })
            })
        } else {
            None
        };
        stack.push(Delimiter {
            close,
            call,
            next_argument: index + 1,
        });
    }
    calls.sort_by_key(|call| call.callee.bytes.start);
    calls
}

fn recover_argument(tokens: &[Token]) -> Option<RecoveredArgument> {
    use TokenKind::*;
    let (kind, value) = match tokens {
        [name, equal, value @ ..] if matches!(name.kind, Identifier(_)) && equal.kind == Eq => {
            (ArgumentKind::Named(region(name.span)), value)
        }
        [first, second, value @ ..] if first.kind == Star && second.kind == Star => {
            (ArgumentKind::NamedSpread, value)
        }
        [first, value @ ..] if first.kind == Star => (ArgumentKind::Spread, value),
        _ => (ArgumentKind::Positional, tokens),
    };
    Some(RecoveredArgument {
        kind,
        value: region(value.first()?.span.merge(value.last()?.span)),
    })
}

fn classify(line: &Line<'_>, input: &[u8], names: &[&str]) -> Vec<&'static str> {
    use TokenKind::*;
    let tokens = line.tokens;
    let mut reasons = Vec::new();
    if matches!(&tokens[0].kind, Identifier(word) if word == "import" || word == "from") {
        return vec!["dependency"];
    }
    let mut depth = 0usize;
    for (i, token) in tokens.iter().enumerate() {
        let next = tokens.get(i + 1).map(|t| &t.kind);
        let previous = i.checked_sub(1).map(|i| &tokens[i].kind);
        let reason = match &token.kind {
            LParen | LBracket => {
                depth += 1;
                None
            }
            RParen | RBracket => {
                depth = depth.saturating_sub(1);
                None
            }
            LBrace | RBrace => Some("collection or explicit block"),
            Colon if depth > 0 && function_name(line).is_none() => {
                Some("collection field or slice")
            }
            Star if function_name(line).is_some() || matches!(previous, Some(Comma | LParen)) => {
                Some("variadic argument")
            }
            Eq if depth > 0 => Some("named argument"),
            Dot if matches!(previous, Some(Identifier(_) | RParen | RBracket)) => {
                Some("member access")
            }
            KwIn if tokens[0].kind != KwFor => Some("membership"),
            KwIf | KwElse if i > 0 => Some("conditional expression"),
            Unknown(_) => Some("unrecognized token"),
            Str(_)
                if !matches!(
                    literal_prefix(&input[token.span.start..token.span.end]),
                    b"" | b"r" | b"R"
                ) =>
            {
                Some("unresolved literal prefix")
            }
            Identifier(word)
                if next == Some(&LParen)
                    && !names.contains(&word.as_str())
                    && !matches!(word.as_str(), "print" | "len" | "range") =>
            {
                Some("unresolved call")
            }
            Identifier(word) if matches!(word.as_str(), "if" | "else" | "is") => {
                Some("unresolved operator")
            }
            Comma if depth == 0 => Some("tuple or destructuring"),
            _ => None,
        };
        if let Some(reason) = reason {
            if !reasons.contains(&reason) {
                reasons.push(reason);
            }
        }
    }
    if tokens
        .windows(3)
        .any(|t| t[0].kind == Dot && t[2].kind == LParen)
        && !reasons.contains(&"unresolved call")
    {
        reasons.push("unresolved call");
    }
    reasons
}

fn translate(line: &Line<'_>, bytes: &[u8], locals: &mut [Vec<String>]) -> Option<String> {
    use TokenKind::*;
    let tokens = line.tokens;
    if layout_header(line) {
        if let Some(name) = function_name(line) {
            if !matches!(tokens.get(tokens.len() - 2)?.kind, RParen) {
                return None;
            }
            let arguments = &bytes[tokens[2].span.start..tokens[tokens.len() - 2].span.end];
            return Some(format!(
                "fn {name}{} {{",
                std::str::from_utf8(arguments).ok()?
            ));
        }
        if let [head, binding, membership, range, open, args @ .., close, colon] = tokens {
            if head.kind == KwFor
                && membership.kind == KwIn
                && matches!(&range.kind, Identifier(word) if word == "range")
                && open.kind == LParen
                && close.kind == RParen
                && colon.kind == Colon
            {
                let Identifier(name) = &binding.kind else {
                    return None;
                };
                return match args {
                    [end] => Some(format!("for {name} in 0..{} {{", raw(bytes, end)?)),
                    [start, comma, end] if comma.kind == Comma => Some(format!(
                        "for {name} in {}..{} {{",
                        raw(bytes, start)?,
                        raw(bytes, end)?
                    )),
                    _ => None,
                };
            }
        }
    }
    let mut text = String::new();
    if let [Token {
        kind: Identifier(name),
        ..
    }, Token { kind: Eq, .. }, ..] = tokens
    {
        if !locals.iter().any(|scope| scope.contains(name)) {
            locals.last_mut()?.push(name.clone());
            text.push_str("let mut ");
        }
    }
    for (i, token) in tokens.iter().enumerate() {
        if i + 1 == tokens.len() && layout_header(line) {
            text.push('{');
            break;
        }
        match &token.kind {
            Str(decoded) => {
                let value = std::str::from_utf8(decoded).ok()?;
                if value.contains('\0') {
                    return None;
                }
                write!(text, "{value:?} ").unwrap();
            }
            Identifier(name) => {
                text.push_str(match name.as_str() {
                    "and" => "&&",
                    "or" => "||",
                    "not" => "!",
                    "True" => "true",
                    "False" => "false",
                    _ => name,
                });
                text.push(' ');
            }
            _ => {
                text.push_str(raw(bytes, token)?);
                text.push(' ');
            }
        }
    }
    Some(text)
}

fn raw<'a>(bytes: &'a [u8], token: &Token) -> Option<&'a str> {
    std::str::from_utf8(token.raw(bytes)?).ok()
}

#[derive(Default)]
struct Projection {
    omitted: BTreeSet<usize>,
    arrays: BTreeMap<usize, ArrayBinding>,
}

struct ArrayBinding {
    name: String,
    helper: String,
    first: i64,
    step: i64,
    count: usize,
    literal: Region,
    consumer: Region,
}

impl ArrayBinding {
    fn helper_source(&self, source: &mut String) {
        let zeros = vec![0; self.count];
        writeln!(
            source,
            "fn {}() -> [int] {{\nlet mut values = {zeros:?}\nfor index in 0..{} {{\nvalues[index] = ({}) + index * ({})\n}}\nreturn values\n}}",
            self.helper, self.count, self.first, self.step
        ).unwrap();
    }

    fn evidence(&self) -> Evidence {
        Evidence {
            origin: Origin::Inferred,
            construct: self.helper.clone(),
            relationship: format!(
                "all {} integers in the byte literal satisfy {} + index * {}; the array supplies the loop over {}",
                self.count, self.first, self.step, self.name
            ),
            regions: vec![self.literal.clone(), self.consumer.clone()],
        }
    }
}

fn projection_edits(
    lines: &[Line<'_>],
    reports: &[RecoveredStatement],
    input: &[u8],
    budget: &mut Budget,
) -> Projection {
    use TokenKind::*;
    let mut edits = Projection::default();
    if !budget.charge(lines.iter().map(|line| line.tokens.len() as u64).sum()) {
        return edits;
    }
    let mut consumers = BTreeMap::new();
    let mut writes = BTreeMap::new();
    let mut names = BTreeSet::new();
    for line in lines {
        for token in line.tokens {
            if let Identifier(name) = &token.kind {
                names.insert(name.as_str());
            }
        }
        if line.indent != 0 {
            continue;
        }
        match line.tokens {
            [head, variable, membership, Token {
                kind: Identifier(name),
                ..
            }, colon]
                if head.kind == KwFor
                    && matches!(variable.kind, Identifier(_))
                    && membership.kind == KwIn
                    && colon.kind == Colon =>
            {
                consumers.entry(name.as_str()).or_insert(line);
            }
            [Token {
                kind: Identifier(name),
                ..
            }, op, ..]
                if matches!(
                    op.kind,
                    Eq | PlusEq | MinusEq | StarEq | SlashEq | PercentEq
                ) =>
            {
                *writes.entry(name.as_str()).or_insert(0usize) += 1;
            }
            _ => {}
        }
    }
    for (line, report) in lines.iter().zip(reports) {
        // A standalone call with no nested calls or assignment can be
        // withheld as an effect; no executable replacement value is made.
        if let [call] = report.calls.as_slice() {
            if report.unresolved.contains(&"unresolved call")
                && call.callee.bytes.start == line.span.start
                && line.tokens.last().is_some_and(|token| token.kind == RParen)
                && line
                    .tokens
                    .iter()
                    .filter(|token| matches!(token.kind, LParen | RParen))
                    .count()
                    == 2
            {
                edits.omitted.insert(line.span.start);
            }
        }
        if line.indent != 0 || edits.arrays.len() == 4 {
            continue;
        }
        let [Token {
            kind: Identifier(name),
            ..
        }, equal, token @ Token {
            kind: Str(value), ..
        }] = line.tokens
        else {
            continue;
        };
        let Some(consumer) = consumers.get(name.as_str()) else {
            continue;
        };
        if equal.kind != Eq
            || writes.get(name.as_str()) != Some(&1)
            || consumer.span.start <= line.span.end
            || !matches!(
                literal_prefix(token.raw(input).unwrap_or_default()),
                b"b" | b"B"
            )
            || value.len() > 1024
            || !budget.charge(value.len() as u64)
        {
            continue;
        }
        let Some(values) = value
            .trim_ascii()
            .split(|byte| *byte == b'\n')
            .take(65)
            .map(|row| {
                std::str::from_utf8(row.trim_ascii())
                    .ok()?
                    .parse::<i32>()
                    .ok()
                    .map(i64::from)
            })
            .collect::<Option<Vec<_>>>()
        else {
            continue;
        };
        if !(4..=64).contains(&values.len()) {
            continue;
        }
        let first = values[0];
        let step = values[1] - first;
        if values.windows(2).any(|pair| pair[1] - pair[0] != step) {
            continue;
        }
        let helper = format!("__probably_array_{}", edits.arrays.len());
        if names.contains(helper.as_str()) {
            continue;
        }
        edits.arrays.insert(
            line.span.start,
            ArrayBinding {
                name: name.clone(),
                helper,
                first,
                step,
                count: values.len(),
                literal: region(token.span),
                consumer: region(consumer.span),
            },
        );
    }
    edits
}

fn project(lines: &[&Line<'_>], bytes: &[u8], edits: &Projection) -> Option<String> {
    let mut result = String::new();
    for line in lines {
        if let Some(binding) = edits.arrays.get(&line.span.start) {
            binding.helper_source(&mut result);
        }
    }
    let mut blocks = Vec::new();
    let mut locals = vec![Vec::new()];
    for (i, line) in lines.iter().enumerate() {
        while blocks.last().is_some_and(|indent| line.indent <= *indent) {
            result.push_str("}\n");
            blocks.pop();
            locals.pop();
        }
        if layout_header(line) {
            if !lines
                .get(i + 1)
                .is_some_and(|next| next.indent > line.indent)
            {
                return None;
            }
            blocks.push(line.indent);
            let mut bindings = Vec::new();
            if let Some(name) = function_name(line) {
                for param in parse(translate(line, bytes, &mut locals)?.as_bytes())
                    .program
                    .functions()
                    .find(|f| f.name == name)?
                    .params
                    .iter()
                {
                    bindings.push(param.name.clone());
                }
            } else if let [Token {
                kind: TokenKind::KwFor,
                ..
            }, Token {
                kind: TokenKind::Identifier(name),
                ..
            }, ..] = line.tokens
            {
                bindings.push(name.clone());
            }
            locals.push(bindings);
        }
        if let Some(binding) = edits.arrays.get(&line.span.start) {
            locals.last_mut()?.push(binding.name.clone());
            writeln!(result, "let mut {} = {}()", binding.name, binding.helper).unwrap();
        } else {
            writeln!(result, "{}", translate(line, bytes, &mut locals)?).unwrap();
        }
    }
    for _ in blocks {
        result.push_str("}\n");
    }
    Some(result)
}

pub(crate) struct Discovery {
    pub report: Recovery,
    pub executable: Option<Candidate>,
    pub structural: Option<Candidate>,
    pub total_functions: usize,
    pub total_control: usize,
}

pub(crate) fn inspect(
    input: &[u8],
    options: &CompileOptions,
    budget: &mut Budget,
) -> Option<Discovery> {
    let limit = [0, 8192, 32768, 65536][options.inference_level as usize];
    if input.len() > limit {
        return None;
    }
    let has_layout_hint = input.split(|b| *b == b'\n').any(|line| {
        let line = line.trim_ascii();
        [
            b"def ".as_slice(),
            b"fn ",
            b"function ",
            b"for ",
            b"while ",
            b"if ",
        ]
        .iter()
        .any(|prefix| line.starts_with(prefix))
            && line.ends_with(b":")
    });
    let has_script_hint = options.inference_level >= 2
        && input.contains(&b'.')
        && input.contains(&b'(')
        && input.contains(&b'\n')
        && !input.iter().any(|byte| matches!(byte, b'{' | b'}'))
        && probably_syntax::probably_text(input);
    if (!has_layout_hint && !has_script_hint) || !budget.charge(input.len() as u64) {
        return None;
    }
    let lexical = probably_syntax::lexer::lex_layout(input);
    let lines = lines(input, &lexical.tokens);
    let justified = lines
        .windows(2)
        .any(|pair| layout_header(&pair[0]) && pair[1].indent > pair[0].indent);
    let has_qualified_call = has_script_hint
        && lines.len() >= 2
        && !lexical
            .tokens
            .iter()
            .any(|token| matches!(token.kind, TokenKind::LBrace | TokenKind::RBrace))
        && lines.iter().any(|line| {
            line.tokens.windows(3).any(|tokens| {
                tokens[0].kind == TokenKind::Dot
                    && matches!(tokens[1].kind, TokenKind::Identifier(_))
                    && tokens[2].kind == TokenKind::LParen
            })
        });
    if !justified && !has_qualified_call {
        return None;
    }

    let names: Vec<_> = lines.iter().filter_map(function_name).collect();
    let mut report = Recovery::default();
    let mut scope = None;
    let mut literals = Vec::new();
    let mut binary_literals = Vec::new();
    for line in &lines {
        if scope.is_some_and(|(_, indent)| indent >= line.indent) {
            scope = None;
        }
        if let Some(name) = function_name(line) {
            scope = Some((name, line.indent));
        }
        let unresolved = classify(line, input, &names);
        report.unresolved_calls += usize::from(unresolved.contains(&"unresolved call"));
        report.unsupported_statements += usize::from(!unresolved.is_empty());
        report.statements.push(RecoveredStatement {
            region: region(line.span),
            scope: scope.map(|(name, _)| name.to_owned()),
            indent: line.indent,
            spelling: String::from_utf8_lossy(&input[line.span.start..line.span.end]).into_owned(),
            unresolved,
            projected: false,
            calls: recover_calls(line),
            blocked_by: None,
            decision: None,
        });
        for token in line.tokens {
            if let TokenKind::Str(value) = &token.kind {
                let spelling = &input[token.span.start..token.span.end];
                let prefix = literal_prefix(spelling);
                let quote = spelling.get(prefix.len()).copied().unwrap_or_default();
                report.literals.push(Literal {
                    region: region(token.span),
                    prefix: String::from_utf8_lossy(prefix).into_owned(),
                    spelling: String::from_utf8_lossy(spelling).into_owned(),
                    multiline: spelling[prefix.len()..].starts_with(&[quote; 3]),
                });
                if options.inference_level >= 2
                    && value.len() <= 2048
                    && literals.len() < 12
                    && value.contains(&b'\n')
                    && matches!(prefix, b"" | b"r" | b"b" | b"R" | b"B")
                {
                    literals.push((value.clone(), region(token.span)));
                }
            }
        }
        if options.inference_level >= 2 && binary_literals.len() < 4 {
            if let Some((values, span)) = byte_array(line.tokens) {
                report.literals.push(Literal {
                    region: region(span),
                    prefix: "array".into(),
                    spelling: String::from_utf8_lossy(&input[span.start..span.end]).into_owned(),
                    multiline: false,
                });
                binary_literals.push((values, region(span)));
            }
        }
    }
    literals.extend(binary_literals);
    literals.sort_by_key(|(_, source)| source.bytes.start);

    let all: Vec<_> = lines.iter().collect();
    let whole = (report.unsupported_statements == 0)
        .then(|| project(&all, input, &Projection::default()))
        .flatten()
        .and_then(|source| verified_projection(source, options, budget));
    let structural = if whole.is_none() {
        crate::structure::literal_candidate(&literals, options, budget)
    } else {
        None
    };
    let mut selected_lines = Vec::new();
    let mut edits = Projection::default();
    let mut selected_omissions = BTreeSet::new();
    let mut executable = if whole.is_some() {
        selected_lines = all;
        whole
    } else if options.inference_level >= 2 {
        edits = projection_edits(&lines, &report.statements, input, budget);
        selected_lines = independent_lines(
            &lines,
            &mut report.statements,
            &edits,
            &mut selected_omissions,
            budget,
        )
        .unwrap_or_default();
        // Compose a producer only when its explicit source consumer survived.
        let orphaned: BTreeSet<_> = edits
            .arrays
            .iter()
            .filter(|(_, binding)| {
                selected_lines
                    .binary_search_by_key(&binding.consumer.bytes.start, |line| line.span.start)
                    .is_err()
            })
            .map(|(&start, _)| start)
            .collect();
        selected_lines.retain(|line| !orphaned.contains(&line.span.start));
        let has_entry = selected_lines.iter().any(|line| {
            line.indent == 0
                && (function_name(line) == Some("main") || function_name(line).is_none())
        });
        // When independent data survives, prefer it to a lone top-level
        // expression or declaration left behind by an unsupported region.
        let has_work = selected_lines.iter().any(|line| {
            matches!(line.tokens[0].kind, TokenKind::KwFor | TokenKind::KwWhile)
                || function_name(line) == Some("main")
                || matches!(&line.tokens[0].kind, TokenKind::Identifier(name) if name == "print")
        });
        if has_entry && has_work {
            project(&selected_lines, input, &edits)
                .and_then(|source| verified_projection(source, options, budget))
                .map(|mut candidate| {
                    candidate.interpretation.summary =
                        "verified partial semantic recovery of independent layout regions".into();
                    candidate
                })
        } else {
            None
        }
    } else {
        None
    };
    if executable.is_none() {
        selected_lines.clear();
    }
    for (statement, line) in report.statements.iter_mut().zip(&lines) {
        statement.projected = selected_lines
            .binary_search_by_key(&line.span.start, |line| line.span.start)
            .is_ok();
    }
    let mut omitted = 0;
    let mut arrays = Vec::new();
    if executable.is_some() {
        for statement in &mut report.statements {
            let start = statement.region.bytes.start;
            if statement.projected {
                if let Some(binding) = edits.arrays.get(&start) {
                    statement.decision = Some(ProjectionDecision::ReconstructedArray);
                    arrays.push(binding.evidence());
                }
            } else if selected_omissions.contains(&start) {
                statement.decision = Some(ProjectionDecision::OmittedCall);
                omitted += 1;
            }
        }
    }
    if arrays.is_empty() {
        if let (Some(code), Some(data)) = (&executable, &structural) {
            if let Some(mixed) = compose(code, data, options, budget) {
                executable = Some(mixed);
            }
        }
    }
    if let Some(candidate) = &mut executable {
        if omitted > 0 {
            candidate.interpretation.evidence.push(format!(
                "{omitted} standalone call(s) omitted; their effects are unresolved"
            ));
        }
        if !arrays.is_empty() {
            candidate.interpretation.summary =
                "verified layout recovery consuming reconstructed numeric arrays".into();
            candidate.interpretation.provenance.extend(arrays);
        }
        let withheld = lines.len() - selected_lines.len();
        let loss = withheld.min(12) as i64 + 2 * omitted.min(4) as i64;
        candidate.interpretation.score -= loss;
        candidate.interpretation.evidence.push(format!(
            "{} projected layout statements, {withheld} withheld; layout loss penalty {loss}",
            selected_lines.len(),
        ));
    }
    report.projected_statements = selected_lines.len();
    report.withheld_functions = names.len()
        - selected_lines
            .iter()
            .filter(|l| function_name(l).is_some())
            .count();
    let is_control = |line: &Line<'_>| layout_header(line) && function_name(line).is_none();
    let total_control = lines.iter().filter(|l| is_control(l)).count();
    report.withheld_control =
        total_control - selected_lines.iter().filter(|l| is_control(l)).count();
    Some(Discovery {
        report,
        executable,
        structural,
        total_functions: names.len(),
        total_control,
    })
}

fn byte_array(tokens: &[Token]) -> Option<(Vec<u8>, Span)> {
    use TokenKind::*;
    for (start, left) in tokens
        .iter()
        .enumerate()
        .filter(|(_, token)| token.kind == LBracket)
    {
        let mut values = Vec::new();
        let mut expect_value = true;
        for token in tokens.iter().skip(start + 1).take(513) {
            match token.kind {
                Int(number) if expect_value => {
                    let Ok(byte) = u8::try_from(number) else {
                        break;
                    };
                    values.push(byte);
                    expect_value = false;
                }
                Comma if !expect_value => expect_value = true,
                RBracket if (12..=256).contains(&values.len()) => {
                    return Some((values, left.span.merge(token.span)));
                }
                _ => break,
            }
        }
    }
    None
}

/// Follow dependencies between complete layout regions. An unsupported write
/// invalidates uses of that name even if an earlier assignment still parses.
fn independent_lines<'a, 'source>(
    lines: &'a [Line<'source>],
    statements: &mut [RecoveredStatement],
    edits: &Projection,
    selected_omissions: &mut BTreeSet<usize>,
    budget: &mut Budget,
) -> Option<Vec<&'a Line<'source>>> {
    use TokenKind::*;
    let work = lines.iter().map(|line| line.tokens.len() as u64).sum();
    if !budget.charge(work) {
        return None;
    }

    let mut regions = Vec::new();
    let mut start = 0;
    while start < lines.len() {
        let end = (start + 1..lines.len())
            .find(|&i| lines[i].indent <= lines[start].indent && lines[i].tokens[0].kind != KwElse)
            .unwrap_or(lines.len());
        regions.push(start..end);
        start = end;
    }
    let mut readers: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    let mut definitions = vec![Vec::new(); regions.len()];
    let mut withheld = vec![false; regions.len()];
    let mut pending = VecDeque::new();
    for (id, range) in regions.iter().enumerate() {
        if statements[range.clone()].iter().any(|stmt| {
            let start = stmt.region.bytes.start;
            !stmt.unresolved.is_empty()
                && !edits.omitted.contains(&start)
                && !edits.arrays.contains_key(&start)
        }) {
            withheld[id] = true;
            pending.push_back(id);
        }
        let function = function_name(&lines[range.start]);
        let mut parameters = BTreeSet::new();
        if let Some(name) = function {
            let header = &lines[range.start];
            definitions[id].push((name, header.span));
            let params = &header.tokens[3..header.tokens.len() - 1];
            for chunk in params.split(|token| token.kind == Comma) {
                if let Some(Token {
                    kind: Identifier(name),
                    ..
                }) = chunk.first()
                {
                    parameters.insert(name.as_str());
                }
            }
        }
        for (i, line) in lines[range.clone()].iter().enumerate() {
            // Parameters and declarations of this function are not reads.
            if i == 0 && function.is_some() {
                continue;
            }
            let binding = match line.tokens {
                [Token { kind: KwLet, .. }, Token { kind: KwMut, .. }, ..] => 2,
                [Token { kind: KwLet, .. }, ..] => 1,
                _ => 0,
            };
            let destructuring = line
                .tokens
                .iter()
                .position(|token| token.kind == Eq)
                .filter(|&end| {
                    end >= 3
                        && end % 2 == 1
                        && line.tokens[..end].iter().enumerate().all(|(i, token)| {
                            if i % 2 == 0 {
                                matches!(token.kind, Identifier(_))
                            } else {
                                token.kind == Comma
                            }
                        })
                });
            for (position, token) in line.tokens.iter().enumerate() {
                let Identifier(name) = &token.kind else {
                    continue;
                };
                let previous = position.checked_sub(1).map(|p| &line.tokens[p].kind);
                if previous == Some(&Dot) || parameters.contains(name.as_str()) {
                    continue;
                }
                let next = line.tokens.get(position + 1).map(|token| &token.kind);
                let assignment = position == binding
                    && (binding > 0
                        || matches!(
                            next,
                            Some(Eq | PlusEq | MinusEq | StarEq | SlashEq | PercentEq)
                        ));
                let pattern_binding = destructuring.is_some_and(|end| position < end);
                if function.is_none() && (assignment || pattern_binding) {
                    definitions[id].push((name, token.span));
                }
                if next == Some(&Eq) || pattern_binding || (assignment && binding > 0) {
                    continue;
                }
                let uses = readers.entry(name).or_default();
                if uses.last() != Some(&id) {
                    uses.push(id);
                }
            }
        }
    }
    while let Some(id) = pending.pop_front() {
        for &(name, definition) in &definitions[id] {
            // Every dependent region is withheld once. Dropping the reader
            // list also bounds work for repeated assignments to one name.
            for dependent in readers.remove(name).into_iter().flatten() {
                if withheld[dependent] {
                    continue;
                }
                withheld[dependent] = true;
                pending.push_back(dependent);
                statements[regions[dependent].start].blocked_by = Some(WithheldDependency {
                    name: name.to_owned(),
                    definition: region(definition),
                });
            }
        }
    }

    Some(
        regions
            .into_iter()
            .zip(withheld)
            .filter(|(_, withheld)| !withheld)
            .flat_map(|(range, _)| &lines[range])
            .filter(|line| {
                if edits.omitted.contains(&line.span.start) {
                    selected_omissions.insert(line.span.start);
                    false
                } else {
                    true
                }
            })
            .collect(),
    )
}

fn verified_projection(
    source: String,
    options: &CompileOptions,
    budget: &mut Budget,
) -> Option<Candidate> {
    check_projection(source, options, budget).ok()
}

pub(crate) enum ProjectionFailure {
    Budget,
    Syntax,
    Semantic,
    Verify,
}

pub(crate) fn check_projection(
    source: String,
    options: &CompileOptions,
    budget: &mut Budget,
) -> Result<Candidate, ProjectionFailure> {
    if !budget.charge(source.len() as u64) {
        return Err(ProjectionFailure::Budget);
    }
    let mut parsed = parse(source.as_bytes());
    if parsed.limited
        || parsed.unknown_bytes > 0
        || parsed
            .repairs
            .iter()
            .any(|r| r.kind != probably_syntax::RepairKind::SynthesizeEntryPoint)
    {
        return Err(ProjectionFailure::Syntax);
    }
    // The layout script entry contains recovered calls. It is an ordinary
    // caller in this candidate even when the parser had to supply its name.
    for item in &mut parsed.program.items {
        if let probably_syntax::Item::Function(function) = item {
            if function.name == "main" && function.synthesized {
                function.synthesized = false;
                function.ret = Some(probably_syntax::TypeExpr::Named(
                    "unit".into(),
                    Span::empty(0),
                ));
            }
        }
    }
    let mut propagation = Budget::new(budget.remaining().min(2000));
    let lowered = crate::lower::lower_program(
        &mut parsed.program,
        options.inference_level,
        &mut propagation,
        None,
    );
    budget.charge(propagation.spent);
    if !lowered.repairs.is_empty() {
        return Err(ProjectionFailure::Semantic);
    }
    if probably_ir::verify(&lowered.module).is_err() {
        return Err(ProjectionFailure::Verify);
    }
    let (source, signatures_pinned) =
        stable_projection_source(parsed.program, &lowered.module, budget);
    let kind = InterpretationKind::Repaired;
    let mut interpretation = Interpretation::new(
        kind,
        90,
        "verified indentation-based semantic recovery",
        110,
    );
    if signatures_pinned {
        interpretation.evidence.push(
            "inferred signatures emitted explicitly after equivalent zero-inference lowering"
                .into(),
        );
    }
    Ok(Candidate {
        source,
        kind,
        interpretation,
    })
}

fn stable_projection_source(
    mut program: probably_syntax::Program,
    module: &probably_ir::Module,
    budget: &mut Budget,
) -> (String, bool) {
    use probably_ir::Type;
    use probably_syntax::{Item, TypeExpr};

    fn syntax_type(ty: &Type) -> TypeExpr {
        let span = Span::empty(0);
        match ty {
            Type::Array(inner) => TypeExpr::Array(Box::new(syntax_type(inner)), span),
            other => TypeExpr::Named(other.name(), span),
        }
    }

    let original = probably_syntax::pretty_program(&program);
    let functions: BTreeMap<_, _> = module
        .functions
        .iter()
        .map(|f| (f.name.as_str(), f))
        .collect();
    let mut changed = false;
    for item in &mut program.items {
        let Item::Function(decl) = item else { continue };
        let Some(function) = functions.get(decl.name.as_str()) else {
            continue;
        };
        for (param, id) in decl.params.iter_mut().zip(&function.params) {
            if let (None, Some(ty)) = (&param.ty, function.local_type(*id)) {
                param.ty = Some(syntax_type(ty));
                changed = true;
            }
        }
        if decl.ret.is_none() && function.ret != Type::Unit {
            decl.ret = Some(syntax_type(&function.ret));
            changed = true;
        }
    }
    if !changed {
        return (original, false);
    }
    let annotated = probably_syntax::pretty_program(&program);
    if !budget.charge(annotated.len() as u64) {
        return (original, false);
    }
    let mut parsed = parse(annotated.as_bytes());
    if parsed.limited || parsed.unknown_bytes != 0 || !parsed.repairs.is_empty() {
        return (original, false);
    }
    let lowered = crate::lower::lower_program(&mut parsed.program, 0, &mut Budget::new(0), None);
    if lowered.repairs.is_empty()
        && probably_ir::verify(&lowered.module).is_ok()
        && probably_ir::print_module(&lowered.module) == probably_ir::print_module(module)
    {
        (annotated, true)
    } else {
        (original, false)
    }
}

fn compose(
    code: &Candidate,
    data: &Candidate,
    options: &CompileOptions,
    budget: &mut Budget,
) -> Option<Candidate> {
    use probably_syntax::{Expr, Item, Stmt};
    let mut program = parse(code.source.as_bytes()).program;
    let mut data_program = parse(data.source.as_bytes()).program;
    let entry = "recovered_records";
    if program.functions().any(|function| {
        function.name == entry
            || (function.name != "main"
                && data_program
                    .functions()
                    .any(|other| other.name == function.name))
    }) {
        return None;
    }
    for item in &mut data_program.items {
        if let Item::Function(function) = item {
            if function.name == "main" {
                function.name = entry.into();
            }
        }
    }
    let main = program.items.iter_mut().find_map(|item| match item {
        Item::Function(f) if f.name == "main" => Some(f),
        _ => None,
    })?;
    let span = Span::empty(0);
    main.body.stmts.insert(
        0,
        Stmt::Expr {
            expr: Expr::call(Expr::ident(entry, span), Vec::new(), span),
            semicolon: true,
        },
    );
    program.items.extend(data_program.items);
    let mut candidate =
        verified_projection(probably_syntax::pretty_program(&program), options, budget)?;
    candidate.interpretation.summary =
        "verified regional code composed with structurally inferred literal records".into();
    candidate.interpretation.score += 8;
    candidate.interpretation.provenance = data.interpretation.provenance.clone();
    candidate
        .interpretation
        .evidence
        .extend(data.interpretation.evidence.clone());
    Some(candidate)
}
