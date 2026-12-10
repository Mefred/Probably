//! Bounded record hypotheses over source regions. Byte ranges are half-open.
use crate::analyze::Candidate;
use crate::options::{Budget, CompileOptions};
use crate::result::{Interpretation, InterpretationKind};
use std::{fmt::Write, ops::Range};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Region {
    pub source: usize,
    pub bytes: Range<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Origin {
    Parsed,
    Inferred,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Evidence {
    pub origin: Origin,
    pub construct: String,
    pub relationship: String,
    pub regions: Vec<Region>,
}

#[derive(Debug)]
enum Column {
    Constant(i64),
    Affine(i64, i64),
    Periodic(Vec<i64>),
    Values(Vec<i64>),
}

impl Column {
    fn infer(values: Vec<i64>) -> Self {
        let first = values[0];
        let step = values[1] - first;
        if values.windows(2).all(|w| w[1] - w[0] == step) {
            return if step == 0 {
                Self::Constant(first)
            } else {
                Self::Affine(first, step)
            };
        }
        for period in 2..=4.min(values.len() / 2) {
            if values
                .iter()
                .enumerate()
                .all(|(i, v)| *v == values[i % period])
            {
                return Self::Periodic(values[..period].to_vec());
            }
        }
        Self::Values(values)
    }

    fn detail(&self) -> String {
        match self {
            Self::Constant(v) => format!("constant field {v}"),
            Self::Affine(start, step) => format!("all rows satisfy {start} + index * {step}"),
            Self::Periodic(values) => format!("period {} verified over all rows", values.len()),
            Self::Values(_) => "varying field retained as an indexed array".into(),
        }
    }
}

struct Records {
    rows: Vec<Region>,
    body: Body,
}

enum Body {
    Numbers(Vec<Column>),
    Text { prefix: String, fields: Vec<String> },
}

fn region(bytes: Range<usize>) -> Region {
    Region { source: 0, bytes }
}

fn numeric_records(input: &[u8], rows: &[Region]) -> Option<Records> {
    for &delimiter in b",|\t " {
        let parsed: Option<Vec<Vec<i64>>> = rows
            .iter()
            .map(|r| {
                let line = std::str::from_utf8(&input[r.bytes.clone()]).ok()?;
                line.trim()
                    .split(char::from(delimiter))
                    .map(|s| {
                        // Small integral fields keep all fitted expressions in range.
                        s.trim().parse::<i32>().ok().map(i64::from)
                    })
                    .collect()
            })
            .collect();
        if let Some(parsed) = parsed {
            let width = parsed[0].len();
            if (1..=8).contains(&width) && parsed.iter().all(|row| row.len() == width) {
                let columns: Vec<_> = (0..width)
                    .map(|i| Column::infer(parsed.iter().map(|r| r[i]).collect()))
                    .collect();
                if width > 1 || !matches!(columns[0], Column::Values(_)) {
                    return Some(Records {
                        rows: rows.to_vec(),
                        body: Body::Numbers(columns),
                    });
                }
            }
        }
    }
    None
}

fn prefix(line: &[u8]) -> Option<&[u8]> {
    let end = line.iter().position(|&b| b == b' ')?;
    (end > 0 && end <= 4 && line[..end].iter().all(u8::is_ascii_punctuation))
        .then_some(&line[..=end])
}

fn text_records(input: &[u8], rows: &[Region]) -> Option<Records> {
    let prefix = prefix(&input[rows[0].bytes.clone()])?;
    let fields = rows
        .iter()
        .map(|r| {
            let field = input[r.bytes.clone()].strip_prefix(prefix)?;
            let field = std::str::from_utf8(field).ok()?;
            (!field.is_empty() && !field.chars().any(char::is_control)).then(|| field.to_owned())
        })
        .collect::<Option<_>>()?;
    Some(Records {
        rows: rows.to_vec(),
        body: Body::Text {
            prefix: String::from_utf8(prefix.to_vec()).ok()?,
            fields,
        },
    })
}

fn delimited(input: &[u8], limit: usize) -> Vec<Records> {
    let mut groups = Vec::new();
    let mut rows = Vec::new();
    let mut offset = 0;
    for line in input
        .split_inclusive(|&b| b == b'\n')
        .chain(std::iter::once(&b""[..]))
    {
        let end = offset + line.len();
        let content = line.strip_suffix(b"\n").unwrap_or(line);
        let content = content.strip_suffix(b"\r").unwrap_or(content);
        let compatible = rows
            .last()
            .is_none_or(|last: &Region| prefix(&input[last.bytes.clone()]) == prefix(content));
        if !compatible || content.is_empty() || content.len() > 512 || rows.len() == 64 {
            if rows.len() >= 3 {
                if let Some(records) =
                    numeric_records(input, &rows).or_else(|| text_records(input, &rows))
                {
                    groups.push(records);
                    if groups.len() == limit {
                        break;
                    }
                }
            }
            rows.clear();
        }
        if !content.is_empty() && content.len() <= 512 {
            rows.push(region(offset..offset + content.len()));
        }
        offset = end;
    }
    groups
}

fn fixed(input: &[u8], max_width: usize, budget: &mut Budget) -> Option<Records> {
    for width in 1..=max_width {
        let count = input.len() / width;
        if !(4..=256).contains(&count) || !input.len().is_multiple_of(width) {
            continue;
        }
        if !budget.charge(input.len() as u64) {
            break;
        }
        let columns: Vec<_> = (0..width)
            .map(|i| Column::infer(input.chunks_exact(width).map(|r| i64::from(r[i])).collect()))
            .collect();
        let fitted = columns
            .iter()
            .filter(|c| !matches!(c, Column::Values(_)))
            .count();
        if fitted == width || (width >= 3 && fitted * 3 >= width * 2) {
            return Some(Records {
                rows: (0..count)
                    .map(|i| region(i * width..(i + 1) * width))
                    .collect(),
                body: Body::Numbers(columns),
            });
        }
    }
    None
}

fn synthesize(groups: Vec<Records>, spent: u64) -> Option<Candidate> {
    if groups.is_empty() {
        return None;
    }
    let mut source = String::new();
    let mut calls = String::new();
    let mut provenance = Vec::new();
    let mut covered = 0;
    let mut terms = 0;
    for (i, records) in groups.into_iter().enumerate() {
        let name = format!("region_{i}");
        let row = format!("row_{i}");
        let count = records.rows.len();
        covered += records.rows.iter().map(|r| r.bytes.len()).sum::<usize>();
        let mut note = |construct: String, relationship: String| {
            provenance.push(Evidence {
                origin: Origin::Inferred,
                construct,
                relationship,
                regions: records.rows.clone(),
            });
        };
        note(name.clone(), format!("{count} consecutive records with a shared layout justify this function and its loop bound"));
        let mut params = Vec::new();
        let mut args = Vec::new();
        let mut operations = String::new();
        let mut setup = String::new();
        match records.body {
            Body::Numbers(columns) => {
                for (j, column) in columns.into_iter().enumerate() {
                    let field = format!("field_{j}");
                    note(format!("{row}.{field}"), column.detail());
                    match column {
                        Column::Constant(value) => writeln!(operations, "print({value})").unwrap(),
                        column => {
                            params.push(format!("{field}: int"));
                            if !matches!(&column, Column::Periodic(values) if values.len() == 2) {
                                writeln!(operations, "print({field})").unwrap();
                            }
                            args.push(match column {
                                Column::Affine(start, step) => {
                                    format!("{start} + index * ({step})")
                                }
                                Column::Periodic(values) if values.len() == 2 => {
                                    let left = values[0];
                                    let right = values[1];
                                    // The row handler receives the phase and selects the observed value.
                                    writeln!(operations, "if {field} == 0 {{ print({left}) }} else {{ print({right}) }}").unwrap();
                                    "index % 2".into()
                                }
                                Column::Periodic(values) => {
                                    writeln!(setup, "let {field} = {values:?}").unwrap();
                                    format!("{field}[index % {}]", values.len())
                                }
                                Column::Values(values) => {
                                    terms += values.len();
                                    writeln!(setup, "let {field} = {values:?}").unwrap();
                                    format!("{field}[index]")
                                }
                                Column::Constant(_) => unreachable!(),
                            });
                        }
                    }
                }
            }
            Body::Text { prefix, fields } => {
                note(
                    format!("{row}.field"),
                    format!(
                        "shared prefix {prefix:?} and varying suffixes justify a field parameter"
                    ),
                );
                params.push("field: str".into());
                operations.push_str(&format!("print({prefix:?} + field)\n"));
                terms += fields.len();
                writeln!(setup, "let fields = {fields:?}").unwrap();
                args.push("fields[index]".into());
            }
        }
        writeln!(source, "fn {row}({}) {{\n{operations}}}", params.join(", ")).unwrap();
        writeln!(
            source,
            "fn {name}() {{\n{setup}for index in 0..{count} {{\n{row}({})\n}}\n}}",
            args.join(", ")
        )
        .unwrap();
        writeln!(calls, "{name}()").unwrap();
    }
    writeln!(source, "fn main() {{\n{calls}}}").unwrap();
    let kind = InterpretationKind::Synthesized;
    let score = 85 + covered.min(2048) as i64 / 64 - terms.min(256) as i64 / 32;
    let mut interpretation = Interpretation::new(
        kind,
        75,
        "synthesized operations from recurring records",
        score,
    );
    interpretation.evidence.push(format!(
        "{covered} record bytes, {terms} residual array entries, {spent} analysis budget units"
    ));
    interpretation.provenance = provenance;
    Some(Candidate {
        source,
        kind,
        interpretation,
    })
}

// Matching punctuation runs provide a bounded region hypothesis independent
// of the enclosing format or any language tag on the opening delimiter.
fn embedded(input: &[u8], budget: &mut Budget) -> Vec<(String, Evidence)> {
    let mut open = None;
    let mut offset = 0;
    let mut attempts = 0;
    let mut output = Vec::new();
    for line in input.split_inclusive(|&b| b == b'\n') {
        let end = offset + line.len();
        let marker = line
            .first()
            .filter(|b| b.is_ascii_punctuation())
            .and_then(|b| {
                let width = line.iter().take_while(|byte| *byte == b).count();
                (3..=8).contains(&width).then_some(&line[..width])
            });
        if let Some((delimiter, start)) = open {
            if marker == Some(delimiter)
                && line[delimiter.len()..].iter().all(u8::is_ascii_whitespace)
            {
                open = None;
                let body = &input[start..offset];
                if body.len() <= 2048 && !body.is_empty() && budget.charge(body.len() as u64) {
                    attempts += 1;
                    let mut parsed = probably_syntax::parse(body);
                    let references_entry = body
                        .split(|b| !b.is_ascii_alphanumeric() && *b != b'_')
                        .filter(|word| *word == b"main")
                        .nth(1)
                        .is_some();
                    let clean = !parsed.limited
                        && parsed.unknown_bytes == 0
                        && parsed.repairs.is_empty()
                        && !references_entry;
                    if clean {
                        let lowered = crate::lower::lower_program(
                            &mut parsed.program.clone(),
                            2,
                            &mut Budget::new(0),
                            None,
                        );
                        if !lowered.repairs.is_empty()
                            || probably_ir::verify(&lowered.module).is_err()
                        {
                            if attempts == 8 {
                                break;
                            }
                            offset = end;
                            continue;
                        }
                        if let [probably_syntax::Item::Function(function)] =
                            parsed.program.items.as_mut_slice()
                        {
                            if function.name == "main"
                                && function.params.is_empty()
                                && function.ret.is_none()
                                && !function.synthesized
                            {
                                let name = format!("embedded_{}", output.len());
                                function.name = name.clone();
                                output.push((probably_syntax::pretty_program(&parsed.program), Evidence {
                                    origin: Origin::Parsed,
                                construct: name,
                                    relationship: "directly parsed entry body between matching delimiters, renamed for composition".into(),
                                    regions: vec![region(start..offset)],
                                }));
                            }
                        }
                    }
                    if attempts == 8 || output.len() == 2 {
                        break;
                    }
                }
            }
        } else if let Some(delimiter) = marker {
            open = Some((delimiter, end));
        }
        offset = end;
    }
    output
}

pub(crate) fn candidates(
    input: &[u8],
    options: &CompileOptions,
    budget: &mut Budget,
) -> Vec<Candidate> {
    let start = budget.spent;
    let cap = [0, 4096, 32768, 65536][usize::from(options.inference_level)];
    let length = input
        .len()
        .min(cap)
        .min(options.max_structural_bytes)
        .min(budget.remaining() as usize);
    if length == 0 {
        return Vec::new();
    }
    budget.charge(length as u64);
    let window = &input[..length];
    let complete = if length == input.len() {
        length
    } else {
        window
            .iter()
            .rposition(|&b| b == b'\n')
            .map_or(0, |i| i + 1)
    };
    let groups = delimited(
        &window[..complete],
        [0, 1, 4, 8][usize::from(options.inference_level)],
    );
    let mut candidates: Vec<_> = synthesize(groups, budget.spent - start)
        .into_iter()
        .collect();
    if (candidates.is_empty() || options.inference_level == 3) && length == input.len() {
        if let Some(records) = fixed(
            window,
            [0, 8, 16, 32][usize::from(options.inference_level)],
            budget,
        ) {
            candidates.extend(synthesize(vec![records], budget.spent - start));
        }
    }
    if options.inference_level >= 2 {
        if let Some(base) = candidates.first() {
            let snippets = embedded(&window[..complete], budget);
            if !snippets.is_empty() {
                let mut mixed = base.clone();
                let at = mixed
                    .source
                    .rfind("fn main() {\n")
                    .expect("generated entry")
                    + "fn main() {\n".len();
                let mut calls = String::new();
                for (source, evidence) in snippets {
                    writeln!(calls, "{}()", evidence.construct).unwrap();
                    mixed.source.push_str(&source);
                    mixed.interpretation.provenance.push(evidence);
                }
                mixed.source.insert_str(at, &calls);
                mixed.interpretation.score += 8;
                mixed
                    .interpretation
                    .summary
                    .push_str(" and preserved delimited code");
                mixed.interpretation.evidence.push(format!(
                    "{} total analysis budget units with regional parsing",
                    budget.spent - start
                ));
                candidates.push(mixed);
            }
        }
    }
    candidates
}

pub(crate) fn literal_candidate(
    literals: &[(Vec<u8>, Region)],
    options: &CompileOptions,
    budget: &mut Budget,
) -> Option<Candidate> {
    let start = budget.spent;
    let mut matches = Vec::new();
    let max = if options.inference_level == 3 { 4 } else { 2 };
    for (data, origin) in literals.iter().take(16) {
        if data.len() > 2048 || !budget.charge(data.len() as u64) {
            continue;
        }
        let group = delimited(data, 1).pop().or_else(|| fixed(data, 8, budget));
        if let Some(group) = group {
            matches.push((group, origin.clone()));
        }
    }
    // Fitted numeric relationships explain more than replaying text fields.
    matches.sort_by_key(|(group, _)| matches!(group.body, Body::Text { .. }));
    matches.truncate(max);
    matches.sort_by_key(|(_, origin)| origin.bytes.start);
    let (groups, origins): (Vec<_>, Vec<_>) = matches.into_iter().unzip();
    let mut candidate = synthesize(groups, budget.spent - start)?;
    for evidence in &mut candidate.interpretation.provenance {
        let index = evidence
            .construct
            .split('_')
            .nth(1)?
            .split('.')
            .next()?
            .parse::<usize>()
            .ok()?;
        evidence.regions = vec![origins.get(index)?.clone()];
        evidence
            .relationship
            .push_str(" in the decoded literal; range denotes its original spelling");
    }
    candidate.interpretation.summary =
        "synthesized record operations from literals in unresolved code".into();
    Some(candidate)
}
