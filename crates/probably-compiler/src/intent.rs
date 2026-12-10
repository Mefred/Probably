//! Signature-guided recovery of calls at lexical statement boundaries.
use crate::analyze::Candidate;
use crate::options::{Budget, CompileOptions};
use crate::structure::{Evidence, Origin, Region};
use probably_syntax::{Program, Repair, RepairKind, Span, Token, TokenKind, TypeExpr};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

struct Operation {
    text_parameters: Vec<bool>,
}

struct Context<'a> {
    input: &'a str,
    operations: BTreeMap<&'a str, Operation>,
    bindings: BTreeSet<&'a str>,
    level: u8,
}

#[derive(Default)]
struct ArgumentEdits {
    repairs: Vec<Repair>,
    evidence: Vec<Evidence>,
}

struct Rewrite {
    span: Span,
    source: String,
    edits: ArgumentEdits,
    calls: usize,
}

pub(crate) enum Attempt {
    Accepted(Box<Candidate>, Vec<Repair>),
    Rejected(String),
}

fn identifier(token: &Token) -> Option<&str> {
    match &token.kind {
        TokenKind::Identifier(name) => Some(name),
        _ => None,
    }
}

impl Context<'_> {
    fn spelling(&self, tokens: &[Token]) -> Option<&str> {
        self.input
            .get(tokens.first()?.span.start..tokens.last()?.span.end)
    }

    fn operation<'a>(
        &'a self,
        spelling: &str,
        allow_typo: bool,
    ) -> Option<(&'a str, &'a Operation)> {
        if let Some((name, operation)) = self.operations.get_key_value(spelling) {
            return Some((name, operation));
        }
        if !allow_typo || self.level < 2 || !(4..=24).contains(&spelling.len()) {
            return None;
        }
        let mut matches = self
            .operations
            .iter()
            .filter(|(name, _)| transposition(name, spelling));
        let (&name, operation) = matches.next()?;
        matches.next().is_none().then_some((name, operation))
    }

    fn call(
        &self,
        tokens: &[Token],
        depth: usize,
        edits: &mut ArgumentEdits,
    ) -> Option<(String, usize)> {
        use TokenKind::*;
        let first = tokens.first()?;
        let spelling = identifier(first)?;
        let (name, operation) = self.operation(spelling, depth == 0)?;
        if self.bindings.contains(spelling) || operation.text_parameters.is_empty() {
            return None;
        }
        let tail = tokens.get(1..)?;
        let explicit = tail.first().is_some_and(|t| t.kind == LParen);
        let matched = explicit && tail.last().is_some_and(|t| t.kind == RParen);
        let args = if explicit {
            &tail[1..tail.len() - usize::from(matched)]
        } else {
            tail
        };
        if args.is_empty() {
            return None;
        }
        if !explicit
            && !self.input[first.span.end..args[0].span.start]
                .bytes()
                .any(|b| b.is_ascii_whitespace())
        {
            return None;
        }
        if args.iter().any(|t| {
            matches!(
                t.kind,
                Eq | PlusEq | MinusEq | StarEq | SlashEq | PercentEq | LBrace | RBrace
            )
        }) {
            return None;
        }
        let arity = operation.text_parameters.len();
        let previous_repairs = edits.repairs.len();
        let mut groups = if explicit || arity > 1 {
            comma_groups(args)?
        } else {
            vec![args]
        };
        if !explicit
            && self.level >= 2
            && groups.len() == 1
            && arity > 1
            && args.len() == arity
            && args
                .iter()
                .all(|t| matches!(t.kind, Int(_) | Float(_) | Str(_) | Bool(_) | Identifier(_)))
        {
            groups = args.iter().map(std::slice::from_ref).collect();
            for arg in &args[1..] {
                edits.repairs.push(
                    Repair::new(
                        RepairKind::InsertDelimiter,
                        1,
                        "inserted a comma at a signature-supported argument boundary",
                        Span::empty(arg.span.start),
                    )
                    .with_replacement(","),
                );
            }
        }
        if groups.len() != arity {
            return None;
        }

        let mut rendered = Vec::with_capacity(arity);
        let mut nested = 0;
        for (group, permits_text) in groups.into_iter().zip(&operation.text_parameters) {
            let raw = self.spelling(group)?;
            let span = group.first()?.span.merge(group.last()?.span);
            if self.level >= 2 && depth < 3 && group.len() > 1 {
                let mut trial = ArgumentEdits::default();
                if let Some((call, count)) = self.call(group, depth + 1, &mut trial) {
                    rendered.push(call);
                    nested += count;
                    edits.repairs.extend(trial.repairs);
                    edits.evidence.extend(trial.evidence);
                    continue;
                }
            }
            let known = identifier(group.first()?).is_some_and(|word| self.bindings.contains(word));
            // A closed call containing a single unresolved identifier is
            // already ordinary call syntax, so it needs stronger evidence.
            if *permits_text
                && (!matched || group.len() > 1)
                && !known
                && matches!(group[0].kind, Identifier(_) | Unknown(_))
                && word_region(raw)
            {
                rendered.push(format!("{raw:?}"));
                edits.repairs.push(Repair::new(
                    RepairKind::InsertDelimiter,
                    2,
                    "inferred quotation marks around a source argument",
                    span,
                ));
                edits.evidence.push(evidence(
                    format!("{name} argument"),
                    "inferred string literal from original argument bytes",
                    span,
                ));
            } else {
                rendered.push(raw.into());
                edits.evidence.push(evidence(
                    format!("{name} argument"),
                    "retained as an expression for typed verification",
                    span,
                ));
            }
        }
        if name != spelling {
            edits.repairs.push(
                Repair::new(
                    RepairKind::CorrectIdentifier,
                    2,
                    format!("recovered operation `{name}` from `{spelling}`"),
                    first.span,
                )
                .with_replacement(name),
            );
        }
        if !explicit {
            edits.repairs.push(
                Repair::new(
                    RepairKind::InsertDelimiter,
                    1,
                    "inserted opening call parenthesis",
                    Span::empty(first.span.end),
                )
                .with_replacement("("),
            );
        }
        if !matched {
            edits.repairs.push(
                Repair::new(
                    RepairKind::InsertDelimiter,
                    1,
                    "inserted closing call parenthesis at the argument boundary",
                    Span::empty(tokens.last()?.span.end),
                )
                .with_replacement(")"),
            );
        }
        if edits.repairs.len() == previous_repairs {
            return None;
        }
        edits.evidence.push(evidence(
            name.into(),
            "recognized operation at the source range and checked the recovered call",
            first.span,
        ));
        Some((format!("{name}({})", rendered.join(", ")), nested + 1))
    }
}

fn evidence(construct: String, relationship: &str, span: Span) -> Evidence {
    Evidence {
        origin: Origin::Inferred,
        construct,
        relationship: relationship.into(),
        regions: vec![Region {
            source: 0,
            bytes: span.start..span.end,
        }],
    }
}

fn transposition(a: &str, b: &str) -> bool {
    if a.len() != b.len() || !a.is_ascii() || !b.is_ascii() {
        return false;
    }
    let (a, b) = (a.as_bytes(), b.as_bytes());
    let mut differences = a.iter().zip(b).enumerate().filter(|(_, (x, y))| x != y);
    let (Some((i, _)), Some((j, _))) = (differences.next(), differences.next()) else {
        return false;
    };
    j == i + 1 && a[i] == b[j] && a[j] == b[i] && differences.next().is_none()
}

fn word_region(raw: &str) -> bool {
    raw.chars().next().is_some_and(char::is_alphabetic)
        && raw.chars().all(|ch| {
            ch.is_alphanumeric() || matches!(ch, ' ' | '\t' | '?' | '!' | '.' | ',' | ':' | '’')
        })
}

fn comma_groups(tokens: &[Token]) -> Option<Vec<&[Token]>> {
    use TokenKind::*;
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut start = 0;
    for (i, token) in tokens.iter().enumerate() {
        match token.kind {
            LParen | LBracket => depth += 1,
            RParen | RBracket => depth = depth.checked_sub(1)?,
            Comma if depth == 0 => {
                if start == i {
                    return None;
                }
                parts.push(&tokens[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    if depth != 0 || start == tokens.len() {
        return None;
    }
    parts.push(&tokens[start..]);
    Some(parts)
}

fn chunk_end(input: &str, tokens: &[Token], start: usize) -> usize {
    use TokenKind::*;
    for (i, token) in tokens.iter().enumerate().skip(start + 1) {
        if matches!(token.kind, Semicolon | LBrace | RBrace | Eof)
            || input.as_bytes()[tokens[i - 1].span.end..token.span.start].contains(&b'\n')
        {
            return i;
        }
    }
    tokens.len() - 1
}

pub(crate) fn recover(
    bytes: &[u8],
    program: &Program,
    tokens: &[Token],
    options: &CompileOptions,
    budget: &mut Budget,
) -> Option<Attempt> {
    use TokenKind::*;
    let cap = if options.inference_level == 0 {
        4096
    } else {
        16384
    };
    if bytes.len() > cap {
        return None;
    }
    let input = std::str::from_utf8(bytes).ok()?;
    if input
        .chars()
        .any(|ch| ch.is_control() && !matches!(ch, '\t' | '\r' | '\n'))
    {
        return None;
    }
    let mut operations = BTreeMap::from([
        (
            "print",
            Operation {
                text_parameters: vec![true],
            },
        ),
        (
            "len",
            Operation {
                text_parameters: vec![true],
            },
        ),
        (
            "sqrt",
            Operation {
                text_parameters: vec![false],
            },
        ),
        (
            "abs",
            Operation {
                text_parameters: vec![false],
            },
        ),
    ]);
    if options.inference_level >= 1 {
        for function in program.functions().filter(|f| !f.synthesized).take(32) {
            if function.params.len() <= 8 {
                operations.entry(&function.name).or_insert_with(|| {
                    Operation {
                    text_parameters: function.params.iter().map(|param| {
                        matches!(&param.ty, Some(TypeExpr::Named(name, _)) if name == "str")
                    }).collect(),
                }
                });
            }
        }
    }
    let plausible = tokens.windows(2).enumerate().any(|(i, pair)| {
        let [token, next] = pair else { return false };
        if i > 0
            && !matches!(tokens[i - 1].kind, LBrace | RBrace | Semicolon)
            && !bytes[tokens[i - 1].span.end..token.span.start].contains(&b'\n')
        {
            return false;
        }
        if token.kind == KwLet && options.inference_level >= 2 {
            // A same-line declaration and call can split after its initializer.
            return tokens[i + 1..chunk_end(input, tokens, i)]
                .iter()
                .any(|part| identifier(part).is_some_and(|name| operations.contains_key(name)));
        }
        let Some(name) = identifier(token) else {
            return false;
        };
        if !operations.contains_key(name) {
            return options.inference_level >= 2
                && name.len() >= 4
                && operations.keys().any(|known| transposition(known, name));
        }
        if next.kind != LParen {
            return next.kind.starts_expr() || matches!(next.kind, Unknown(_));
        }
        let end = chunk_end(input, tokens, i);
        let chunk = &tokens[i..end];
        if chunk.last().is_some_and(|token| token.kind == RParen) {
            return chunk.len() >= 5
                && input
                    .get(chunk[2].span.start..chunk[chunk.len() - 2].span.end)
                    .is_some_and(word_region);
        }
        chunk.len() >= 3
    });
    if !plausible {
        return None;
    }
    if !budget.charge(bytes.len() as u64) {
        return Some(Attempt::Rejected(
            "intent recovery skipped: source scan exceeds remaining inference budget".into(),
        ));
    }
    let mut bindings = BTreeSet::new();
    for window in tokens.windows(2) {
        if matches!(window[0].kind, KwLet | KwMut | KwFor) {
            bindings.extend(identifier(&window[1]));
        }
    }
    for function in program.functions() {
        bindings.extend(function.params.iter().map(|p| p.name.as_str()));
    }
    let context = Context {
        input,
        operations,
        bindings,
        level: options.inference_level,
    };
    let mut argument_uses = BTreeMap::new();
    if options.inference_level >= 2 {
        for pair in tokens.windows(2) {
            if identifier(&pair[0]).is_some_and(|name| context.operations.contains_key(name)) {
                if let Some(name) = identifier(&pair[1]) {
                    argument_uses.insert(name, pair[0].span.start);
                }
            }
        }
    }
    let mut rewrites = Vec::new();
    let mut index = 0;
    let mut anchored = false;
    while index < tokens.len() - 1 {
        let token = &tokens[index];
        let boundary = index == 0
            || matches!(tokens[index - 1].kind, LBrace | RBrace | Semicolon)
            || input.as_bytes()[tokens[index - 1].span.end..token.span.start].contains(&b'\n');
        if !boundary {
            index += 1;
            continue;
        }
        let end = chunk_end(input, tokens, index);
        let mut first = index;
        let mut insert_separator = false;
        if options.inference_level >= 2 && token.kind == KwLet {
            if let Some(offset) = tokens[index..end].iter().position(|t| t.kind == Eq) {
                let rhs = index + offset + 1;
                if let Some(call) = (rhs + 1..end).find(|&i| {
                    identifier(&tokens[i]).is_some_and(|word| context.operations.contains_key(word))
                        && matches!(tokens[i - 1].kind, Int(_) | Float(_) | Str(_) | Bool(_))
                }) {
                    first = call;
                    insert_separator = true;
                } else if rhs < end && end - rhs >= 2 {
                    let value = &tokens[rhs..end];
                    let name = tokens.get(index + 1).and_then(identifier);
                    let used = name
                        .and_then(|name| argument_uses.get(name))
                        .is_some_and(|position| *position > value[value.len() - 1].span.end);
                    let raw = context.spelling(value).unwrap_or_default();
                    let known =
                        identifier(&value[0]).is_some_and(|word| context.bindings.contains(word));
                    if used && !known && word_region(raw) {
                        let span = value[0].span.merge(value[value.len() - 1].span);
                        rewrites.push(Rewrite {
                            span, source: format!("{raw:?}"), calls: 0,
                            edits: ArgumentEdits {
                                repairs: vec![Repair::new(RepairKind::InsertDelimiter, 2, "inferred a string literal in a binding used by a recovered call", span)],
                                evidence: vec![evidence("binding initializer".into(), "retained original words as a string for its consuming call", span)],
                            },
                        });
                    }
                }
            }
        }
        let chunk = &tokens[first..end];
        anchored |= chunk.first().and_then(identifier).is_some_and(|word| {
            context.operation(word, true).is_some()
                && !matches!(chunk.get(1).map(|token| &token.kind), Some(LParen))
        });
        if chunk.len() <= 48
            && chunk
                .last()
                .is_some_and(|last| last.span.end - token.span.start <= 512)
        {
            let mut edits = ArgumentEdits::default();
            if let Some((mut source, calls)) = context.call(chunk, 0, &mut edits) {
                if insert_separator {
                    source.insert_str(0, "; ");
                    edits.repairs.push(Repair::new(
                        RepairKind::InsertDelimiter,
                        1,
                        "inserted a statement boundary before the recovered operation",
                        Span::empty(tokens[first].span.start),
                    ));
                }
                rewrites.push(Rewrite {
                    span: tokens[first].span.merge(tokens[end - 1].span),
                    source,
                    edits,
                    calls,
                });
            }
        }
        if rewrites.len() >= 32 {
            break;
        }
        index = end.max(index + 1);
    }
    if rewrites.iter().all(|edit| edit.calls == 0) {
        return anchored.then(|| Attempt::Rejected(
            "intent candidate not generated: no supported argument boundary for a recognized operation".into()
        ));
    }
    let mut source = String::new();
    let mut offset = 0;
    let mut repairs = Vec::new();
    let mut provenance = Vec::new();
    let mut operations = 0;
    for edit in rewrites {
        let original = input.get(offset..edit.span.start)?;
        write!(source, "{original}{}", edit.source).unwrap();
        offset = edit.span.end;
        repairs.extend(edit.edits.repairs);
        provenance.extend(edit.edits.evidence);
        operations += edit.calls;
    }
    source.push_str(input.get(offset..)?);
    let mut candidate = match crate::recovery::check_projection(source, options, budget) {
        Ok(candidate) => candidate,
        Err(failure) => {
            use crate::recovery::ProjectionFailure;
            let reason = match failure {
                ProjectionFailure::Budget => "intent candidate exceeded the verification budget",
                ProjectionFailure::Syntax => "intent candidate rejected: recovered source still required syntax repair",
                ProjectionFailure::Semantic => "intent candidate rejected: arguments or surrounding code still required semantic repair",
                ProjectionFailure::Verify => "intent candidate rejected: executable IR failed verification",
            };
            return Some(Attempt::Rejected(reason.into()));
        }
    };
    let cost: u32 = repairs.iter().map(|repair| repair.cost).sum();
    let operation_bonus = operations.min(6) as i64 * 2;
    let penalty = i64::from(cost.min(20));
    candidate.interpretation.summary = "verified operation and argument recovery".into();
    candidate.interpretation.score = 112 + operation_bonus - penalty;
    candidate.interpretation.provenance.extend(provenance);
    candidate.interpretation.evidence.push(format!(
        "intent candidate: {operations} recovered operation(s), source-backed arguments, repair cost {cost}; score 112 + {operation_bonus} operation evidence - {penalty} repair penalty"
    ));
    Some(Attempt::Accepted(Box::new(candidate), repairs))
}
