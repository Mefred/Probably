//! The compilation pipeline: parse, choose an interpretation, repair, lower.
//!
//! The pipeline is total for source bytes.  Errors are possible only for
//! environmental reasons such as unreadable paths.

use crate::analyze::{self, Candidate};
use crate::lower::{lower_program, LowerOutput};
use crate::options::{Budget, CompileOptions};
use crate::repair::repair_program;
use crate::result::*;
use crate::sig::infer_signatures;
use probably_ir::{ExecLimits, Type};
use probably_syntax::{
    parse, pretty_program_with_files, FunctionDecl, Item, Program, Repair, RepairKind, SourceFile,
    Warning,
};
use std::path::Path;

pub fn compile_bytes(name: &str, bytes: &[u8], options: &CompileOptions) -> CompileOutput {
    let options = options.clone().validated();
    let file = SourceFile::from_bytes(name, bytes.to_vec());
    compile_sources(vec![file], &options).expect("in-memory compilation cannot fail")
}

pub fn compile_path(
    path: impl AsRef<Path>,
    options: &CompileOptions,
) -> Result<CompileOutput, CompileError> {
    let options = options.clone().validated();
    let path = path.as_ref();
    let meta = std::fs::metadata(path).map_err(|e| CompileError::Io {
        path: path.display().to_string(),
        message: e.to_string(),
    })?;
    if meta.is_file() {
        let name = path
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "input".to_string());
        let file =
            SourceFile::read_limited(path, name, &probably_syntax::DiscoveryLimits::default())
                .map_err(|e| CompileError::Io {
                    path: path.display().to_string(),
                    message: e.to_string(),
                })?;
        compile_sources(vec![file], &options)
    } else if meta.is_dir() {
        let (discovered, warnings) =
            probably_syntax::discover(path, &probably_syntax::DiscoveryLimits::default()).map_err(
                |e| CompileError::Io {
                    path: path.display().to_string(),
                    message: e.to_string(),
                },
            )?;
        if discovered.is_empty() {
            return Err(CompileError::NoInput(format!(
                "{} contains no regular files",
                path.display()
            )));
        }
        let files: Vec<SourceFile> = discovered.into_iter().map(|d| d.file).collect();
        let mut output = if let [file] = files.as_slice() {
            compile_single(
                file,
                &options,
                &mut Budget::new(options.inference_budget),
                false,
            )?
        } else {
            compile_sources(files, &options)?
        };
        output.warnings.extend(warnings);
        output.stats.warnings = output.warnings.len();
        Ok(output)
    } else {
        Err(CompileError::NoInput(format!(
            "{} is neither a regular file nor a directory",
            path.display()
        )))
    }
}

pub fn compile_sources(
    files: Vec<SourceFile>,
    options: &CompileOptions,
) -> Result<CompileOutput, CompileError> {
    if files.is_empty() {
        return Err(CompileError::NoInput("no input files".to_string()));
    }
    let options = options.clone().validated();
    let mut budget = Budget::new(options.inference_budget);
    if files.len() == 1 {
        compile_single(&files[0], &options, &mut budget, true)
    } else {
        compile_combined(&files, &options, &mut budget)
    }
}

fn compile_single(
    file: &SourceFile,
    options: &CompileOptions,
    budget: &mut Budget,
    single_inference: bool,
) -> Result<CompileOutput, CompileError> {
    let mut prepared = prepare_unit(
        &file.display_name,
        &file.bytes,
        options,
        budget,
        single_inference,
    );
    let mut repairs = std::mem::take(&mut prepared.repairs);
    let mut warnings = std::mem::take(&mut prepared.warnings);
    let mut lower = lower_program(
        &mut prepared.program,
        options.inference_level,
        budget,
        Some(file.display_name.clone()),
    );
    if prepared.kind == InterpretationKind::Synthesized {
        for function in &mut lower.module.functions {
            function.synthesized = !prepared.interpretation.provenance.iter().any(|e| {
                e.origin == crate::structure::Origin::Parsed && e.construct == function.name
            });
        }
        lower.synthesized_functions = lower
            .module
            .functions
            .iter()
            .filter(|f| f.synthesized)
            .count();
    }
    if single_inference
        && (prepared.kind.is_structural()
            || prepared.interpretation.recovery.is_some()
            || !prepared.interpretation.provenance.is_empty())
    {
        for function in &mut lower.module.functions {
            if let Some(origin) = &mut function.provenance {
                origin.span = None;
                origin.note = Some(prepared.kind.label().into());
            }
            for local in &mut function.locals {
                local.span = None;
            }
        }
    }
    repairs.extend(std::mem::take(&mut lower.repairs));
    warnings.extend(std::mem::take(&mut lower.warnings));
    let source = pretty_program_with_files(&prepared.program, true);
    let stats = build_stats(
        &prepared,
        &lower,
        file.bytes.len(),
        1,
        budget,
        repairs.len(),
        warnings.len(),
    );
    let function_count = lower.module.functions.len();
    Ok(CompileOutput {
        module: lower.module,
        program: prepared.program,
        source,
        repairs,
        warnings,
        interpretation: prepared.interpretation,
        stats,
        units: vec![UnitSummary {
            name: file.display_name.clone(),
            bytes: file.bytes.len(),
            kind: prepared.kind,
            functions: function_count,
        }],
        options: options.clone(),
    })
}

fn compile_combined(
    files: &[SourceFile],
    options: &CompileOptions,
    budget: &mut Budget,
) -> Result<CompileOutput, CompileError> {
    let mut prepared_units = Vec::with_capacity(files.len());
    for file in files {
        prepared_units.push(prepare_unit(
            &file.display_name,
            &file.bytes,
            options,
            budget,
            false,
        ));
    }
    let mut program = Program::new(Vec::new(), probably_syntax::Span::empty(0));
    let mut repairs = Vec::new();
    let mut warnings = Vec::new();
    let mut evidence = Vec::new();
    let mut confidence_total = 0u32;
    let mut used_names: Vec<String> = Vec::new();
    let mut units: Vec<UnitSummary> = Vec::with_capacity(prepared_units.len());
    for unit in &mut prepared_units {
        units.push(UnitSummary {
            name: unit.name.clone(),
            bytes: unit.bytes,
            kind: unit.kind,
            functions: unit.program.functions().count(),
        });
        repairs.extend(unit.repairs.clone());
        warnings.extend(unit.warnings.clone());
        evidence.extend(
            unit.interpretation
                .evidence
                .iter()
                .map(|e| format!("{}: {e}", unit.name)),
        );
        confidence_total += u32::from(unit.interpretation.confidence);
        if unit.kind.is_structural() {
            for item in &mut unit.program.items {
                if let Item::Function(f) = item {
                    if f.name == "main" {
                        let base = format!("unit_{}", probably_syntax::sanitize_name(&unit.name));
                        let mut name = base.clone();
                        let mut n = 2usize;
                        while used_names.contains(&name) {
                            name = format!("{base}_{n}");
                            n += 1;
                        }
                        f.name = name.clone();
                        used_names.push(name.clone());
                        repairs.push(Repair::new(
                            RepairKind::Other,
                            1,
                            format!(
                                "renamed generated entry point for `{}` to `{name}`",
                                unit.name
                            ),
                            probably_syntax::Span::empty(0),
                        ));
                    }
                }
            }
        }
        program.items.append(&mut unit.program.items);
    }
    // Cross-file duplicate resolution and builtin shadowing.
    repair_program(&mut program, options.inference_level, budget, &mut repairs);
    let mut lower = lower_program(&mut program, options.inference_level, budget, None);
    repairs.extend(std::mem::take(&mut lower.repairs));
    warnings.extend(std::mem::take(&mut lower.warnings));
    let source = pretty_program_with_files(&program, true);
    let input_bytes: usize = files.iter().map(|f| f.bytes.len()).sum();
    let confidence = if prepared_units.is_empty() {
        100
    } else {
        (confidence_total / prepared_units.len() as u32) as u8
    };
    let interpretation = Interpretation::new(
        InterpretationKind::Directory,
        confidence,
        format!(
            "compiled {} files: {} canonical, {} structural",
            prepared_units.len(),
            prepared_units
                .iter()
                .filter(|u| !u.kind.is_structural())
                .count(),
            prepared_units
                .iter()
                .filter(|u| u.kind.is_structural())
                .count()
        ),
        70,
    )
    .with_evidence(evidence);
    let prepared = PreparedUnit {
        name: "directory".to_string(),
        bytes: input_bytes,
        program: program.clone(),
        kind: InterpretationKind::Directory,
        interpretation: interpretation.clone(),
        repairs: Vec::new(),
        warnings: Vec::new(),
        probes: prepared_units.iter().map(|u| u.probes).sum(),
    };
    let mut stats = build_stats(
        &prepared,
        &lower,
        input_bytes,
        files.len(),
        budget,
        repairs.len(),
        warnings.len(),
    );
    stats.functions = lower.module.functions.len();
    Ok(CompileOutput {
        module: lower.module,
        program,
        source,
        repairs,
        warnings,
        interpretation,
        stats,
        units,
        options: options.clone(),
    })
}

struct PreparedUnit {
    name: String,
    bytes: usize,
    program: Program,
    kind: InterpretationKind,
    interpretation: Interpretation,
    repairs: Vec<Repair>,
    warnings: Vec<Warning>,
    probes: usize,
}

fn prepare_unit(
    name: &str,
    bytes: &[u8],
    options: &CompileOptions,
    budget: &mut Budget,
    single: bool,
) -> PreparedUnit {
    let (parsed, tokens) = if single {
        probably_syntax::parser::parse_with_tokens(bytes)
    } else {
        (parse(bytes), Vec::new())
    };
    let mut intent_rejection = None;
    if single && (parsed.limited || parsed.unknown_bytes > 0 || !parsed.repairs.is_empty()) {
        match crate::intent::recover(bytes, &parsed.program, &tokens, options, budget) {
            Some(crate::intent::Attempt::Accepted(candidate, mut repairs)) => {
                let legacy = analyze::candidates_limited(bytes, options.max_structural_bytes);
                let (selected, probes) = rank_single(legacy, vec![*candidate], options, budget);
                let mut result = parse(selected.source.as_bytes());
                if selected.kind != InterpretationKind::Repaired {
                    repairs.clear();
                }
                repairs.append(&mut result.repairs);
                for item in &mut result.program.items {
                    set_item_file(item, name);
                }
                return PreparedUnit {
                    name: name.to_owned(),
                    bytes: bytes.len(),
                    program: result.program,
                    kind: selected.kind,
                    interpretation: selected.interpretation,
                    repairs,
                    warnings: result.warnings,
                    probes,
                };
            }
            Some(crate::intent::Attempt::Rejected(reason)) => intent_rejection = Some(reason),
            None => {}
        }
        drop(tokens);
        if let Some(mut recovered) = crate::recovery::inspect(bytes, options, budget) {
            let needs_ranking = recovered.executable.is_none()
                || recovered.structural.is_some()
                || recovered.report.projected_statements < recovered.report.statements.len()
                || recovered
                    .report
                    .statements
                    .iter()
                    .any(|s| s.decision.is_some());
            let (mut selected, probes) = if needs_ranking {
                let legacy = analyze::candidates_limited(bytes, options.max_structural_bytes);
                let alternatives = recovered
                    .executable
                    .take()
                    .into_iter()
                    .chain(recovered.structural.take())
                    .collect();
                rank_single(legacy, alternatives, options, budget)
            } else {
                (
                    recovered
                        .executable
                        .take()
                        .expect("a completed layout projection"),
                    0,
                )
            };
            if selected.kind != InterpretationKind::Repaired {
                recovered.report.projected_statements = 0;
                recovered.report.withheld_functions = recovered.total_functions;
                recovered.report.withheld_control = recovered.total_control;
                for statement in &mut recovered.report.statements {
                    statement.projected = false;
                    statement.decision = None;
                }
                selected.interpretation.evidence.push(format!(
                    "withheld layout projection: {} unsupported statement(s), {} statement(s) with unresolved calls, {} function(s), {} control header(s)",
                    recovered.report.unsupported_statements, recovered.report.unresolved_calls,
                    recovered.report.withheld_functions, recovered.report.withheld_control,
                ));
            }
            if let Some(reason) = intent_rejection {
                selected.interpretation.evidence.push(reason);
            }
            selected.interpretation.recovery = Some(recovered.report);
            let mut selected_parse = parse(selected.source.as_bytes());
            for item in &mut selected_parse.program.items {
                set_item_file(item, name);
            }
            repair_program(
                &mut selected_parse.program,
                options.inference_level,
                budget,
                &mut selected_parse.repairs,
            );
            return PreparedUnit {
                name: name.to_string(),
                bytes: bytes.len(),
                program: selected_parse.program,
                kind: selected.kind,
                interpretation: selected.interpretation,
                repairs: selected_parse.repairs,
                warnings: selected_parse.warnings,
                probes,
            };
        }
    }
    let candidates = if single
        && !parsed.limited
        && parsed.unknown_bytes == 0
        && parsed.repairs.is_empty()
        && program_meaningful(&parsed.program)
    {
        Vec::new()
    } else {
        analyze::candidates_limited(bytes, options.max_structural_bytes)
    };
    // A recognised container header is stronger evidence than a speculative
    // reading of the same bytes as a script full of identifier expressions.
    // Canonical declarations always win, so real source is never displaced.
    let header_like = candidates
        .iter()
        .any(|c| c.kind == InterpretationKind::HeaderStructural);
    let text_like = candidates
        .iter()
        .any(|c| c.kind == InterpretationKind::TextStructural);
    let has_declarations = parsed.program.functions().any(|f| !f.synthesized)
        || parsed
            .program
            .items
            .iter()
            .any(|item| matches!(item, Item::Struct(_) | Item::Impl(_)));
    // Prose can accidentally look like a very damaged script: a word close to
    // `for` becomes a loop header, missing `in`/`{` are inserted, and the whole
    // text is wrapped in a synthesized entry point.  When there are no real
    // declarations, that combination plus a viable text interpretation is
    // better explained as text than as source.  Canonical declarations and
    // ordinary top-level statements never hit this path.
    let speculative_script = text_like
        && !has_declarations
        && parsed
            .repairs
            .iter()
            .any(|r| r.kind == RepairKind::CorrectKeyword)
        && parsed
            .repairs
            .iter()
            .any(|r| r.kind == RepairKind::InsertOperator)
        && parsed
            .repairs
            .iter()
            .any(|r| r.kind == RepairKind::SynthesizeEntryPoint);
    let meaningful = !bytes.is_empty()
        && !parsed.limited
        && parsed.unknown_bytes == 0
        && program_meaningful(&parsed.program)
        && !speculative_script
        && !(header_like && !has_declarations && !parsed.repairs.is_empty());
    let literal_recovery = single
        && !has_declarations
        && parsed
            .repairs
            .iter()
            .any(|r| r.kind == RepairKind::InsertExpression)
        && parsed.program.functions().all(|f| {
            f.body.tail.is_none()
                && f.body.stmts.iter().all(|stmt| {
                    use probably_syntax::{Expr, Stmt};
                    matches!(
                        stmt,
                        Stmt::Expr {
                            expr: Expr::Int(..) | Expr::Unit(..),
                            ..
                        }
                    )
                })
        });
    let synthesized = if single && (!meaningful || literal_recovery) {
        crate::structure::candidates(bytes, options, budget)
    } else {
        Vec::new()
    };
    let mut probes = 0usize;
    let (mut program, mut repairs, warnings, kind, interpretation) =
        if meaningful && (!literal_recovery || synthesized.is_empty()) {
            let cost: u32 = parsed.repairs.iter().map(|r| r.cost).sum();
            let kind = if parsed.repairs.is_empty() {
                InterpretationKind::Canonical
            } else {
                InterpretationKind::Repaired
            };
            let confidence = 100u8.saturating_sub((cost * 2).min(70) as u8);
            let functions = parsed.program.functions().count();
            let interpretation = Interpretation::new(
                kind,
                confidence.max(30),
                if kind.is_canonical() {
                    format!("canonical source with {functions} function(s)")
                } else {
                    format!(
                        "source accepted with {} repair(s) totalling cost {cost}",
                        parsed.repairs.len()
                    )
                },
                if kind.is_canonical() {
                    100
                } else {
                    90 - i64::from(cost.min(50))
                },
            )
            .with_evidence(vec![
                format!("{} tokens", parsed.token_count),
                format!("{} function(s)", functions),
                format!("{} parser repair(s)", parsed.repairs.len()),
                format!("{} unknown byte(s)", parsed.unknown_bytes),
            ]);
            (
                parsed.program,
                parsed.repairs,
                parsed.warnings,
                kind,
                interpretation,
            )
        } else {
            let (chosen, used) = if single {
                rank_single(candidates, synthesized, options, budget)
            } else {
                choose_candidate(&candidates, options, budget)
            };
            probes += used;
            let reparsed = parse(chosen.source.as_bytes());
            (
                reparsed.program,
                reparsed.repairs,
                if parsed.limited {
                    parsed.warnings
                } else {
                    reparsed.warnings
                },
                chosen.kind,
                chosen.interpretation,
            )
        };
    for item in &mut program.items {
        set_item_file(item, name);
    }
    let mut interpretation = interpretation;
    if let Some(reason) = intent_rejection {
        interpretation.evidence.push(reason);
    }
    repair_program(&mut program, options.inference_level, budget, &mut repairs);
    PreparedUnit {
        name: name.to_string(),
        bytes: bytes.len(),
        program,
        kind,
        interpretation,
        repairs,
        warnings,
        probes,
    }
}

fn set_item_file(item: &mut Item, file: &str) {
    match item {
        Item::Function(f) => {
            f.file = Some(file.to_string());
            for p in &mut f.params {
                let _ = p;
            }
        }
        Item::Struct(s) => s.file = Some(file.to_string()),
        Item::Impl(im) => {
            im.file = Some(file.to_string());
            for method in &mut im.methods {
                method.file = Some(file.to_string());
            }
        }
    }
}

fn build_stats(
    unit: &PreparedUnit,
    lower: &LowerOutput,
    input_bytes: usize,
    files: usize,
    budget: &Budget,
    repairs: usize,
    warnings: usize,
) -> CompileStats {
    CompileStats {
        files,
        input_bytes,
        functions: lower.module.functions.len(),
        repairs,
        warnings,
        inferred_functions: lower.synthesized_functions,
        structural_evidence: unit.interpretation.evidence.len(),
        budget_spent: budget.spent,
        budget_total: budget.total,
        interpreted_candidates: unit.probes,
    }
}

fn rank_single(
    legacy: Vec<Candidate>,
    synthesized: Vec<Candidate>,
    options: &CompileOptions,
    budget: &mut Budget,
) -> (Candidate, usize) {
    // Preserve the legacy priority when no newer hypothesis is available.
    if synthesized.is_empty() && options.inference_level < 3 {
        return (legacy[0].clone(), 0);
    }
    let mut ranked: Vec<(Candidate, i64)> = Vec::new();
    let mut report = Vec::new();
    let mut probes = 0;
    let limits = ExecLimits {
        max_steps: options.exec_limits.max_steps.min(50_000),
        max_output_bytes: options.exec_limits.max_output_bytes.min(16 * 1024),
        max_call_depth: options.exec_limits.max_call_depth.min(64),
        max_array_len: options.exec_limits.max_array_len.min(64 * 1024),
    };
    for candidate in synthesized.into_iter().chain(legacy) {
        if ranked
            .iter()
            .any(|(other, _)| other.source == candidate.source)
        {
            continue;
        }
        let mut score = candidate.interpretation.score;
        if candidate.kind == InterpretationKind::Synthesized || options.inference_level == 3 {
            if budget.charge(1) {
                let mut parsed = parse(candidate.source.as_bytes());
                let lowered = lower_program(
                    &mut parsed.program,
                    options.inference_level,
                    &mut Budget::new(0),
                    None,
                );
                if parsed.limited
                    || parsed.unknown_bytes != 0
                    || !parsed.repairs.is_empty()
                    || !lowered.repairs.is_empty()
                    || probably_ir::verify(&lowered.module).is_err()
                {
                    report.push(format!(
                        "{} rejected during validation",
                        candidate.interpretation.summary
                    ));
                    if candidate.kind == InterpretationKind::Synthesized {
                        continue;
                    }
                } else if options.inference_level == 3 {
                    probes += 1;
                    let run = probably_ir::run(&lowered.module, &limits);
                    score += if run.succeeded() {
                        4 - (run.steps / 4096).min(4) as i64
                    } else {
                        -12
                    };
                }
            } else if candidate.kind == InterpretationKind::Synthesized {
                continue;
            }
        }
        report.push(format!(
            "candidate score {score} (static {}): {}",
            candidate.interpretation.score, candidate.interpretation.summary
        ));
        ranked.push((candidate, score));
    }
    // Stable sort leaves generation order as the final tie-break.
    ranked.sort_by_key(|(_, score)| std::cmp::Reverse(*score));
    let (mut chosen, score) = ranked.into_iter().next().unwrap_or_else(|| {
        let fallback = analyze::candidates(b"").remove(0);
        let score = fallback.interpretation.score;
        (fallback, score)
    });
    chosen.interpretation.score = score;
    chosen.interpretation.evidence.extend(report);
    (chosen, probes)
}

fn choose_candidate(
    candidates: &[Candidate],
    options: &CompileOptions,
    budget: &mut Budget,
) -> (Candidate, usize) {
    if candidates.is_empty() {
        // Defensive: the analyzer always returns at least a binary candidate.
        return (analyze::candidates(b"").remove(0), 0);
    }
    if options.inference_level < 3 {
        return (candidates[0].clone(), 0);
    }
    let limits = ExecLimits {
        max_steps: options.exec_limits.max_steps.min(50_000),
        max_output_bytes: options.exec_limits.max_output_bytes.min(16 * 1024),
        max_call_depth: options.exec_limits.max_call_depth.min(64),
        max_array_len: options.exec_limits.max_array_len.min(64 * 1024),
    };
    let mut best: Option<(Candidate, u64)> = None;
    let mut used = 0usize;
    for candidate in candidates {
        if !budget.charge(1) {
            break;
        }
        used += 1;
        if let Some(steps) = probe_candidate(&candidate.source, &limits) {
            match &best {
                Some((_, best_steps)) if *best_steps >= steps => {}
                _ => best = Some((candidate.clone(), steps)),
            }
        }
    }
    match best {
        Some((mut candidate, steps)) => {
            candidate.interpretation.evidence.push(format!(
                "candidate executed in {steps} IR steps under compile-time limits"
            ));
            candidate.interpretation.score += 5;
            (candidate, used)
        }
        None => (candidates[0].clone(), used),
    }
}

fn probe_candidate(source: &str, limits: &ExecLimits) -> Option<u64> {
    let mut parsed = parse(source.as_bytes());
    if parsed.limited || parsed.unknown_bytes != 0 {
        return None;
    }
    let mut probe_budget = Budget::new(2_000);
    let lowered = lower_program(&mut parsed.program, 1, &mut probe_budget, None);
    let run = probably_ir::run(&lowered.module, limits);
    if run.succeeded() {
        Some(run.steps)
    } else {
        None
    }
}

fn expression_meaningful(expr: &probably_syntax::Expr) -> bool {
    use probably_syntax::Expr;
    match expr {
        Expr::Ident(_, _) | Expr::Unit(_) => false,
        Expr::Paren(inner, _) => expression_meaningful(inner),
        Expr::Int(_, _)
        | Expr::Float(_, _)
        | Expr::Bool(_, _)
        | Expr::Str(_, _)
        | Expr::Array(_, _)
        | Expr::Unary { .. }
        | Expr::Binary { .. }
        | Expr::Assign { .. }
        | Expr::Call { .. }
        | Expr::Index { .. }
        | Expr::Field { .. }
        | Expr::Range { .. } => true,
    }
}

fn function_meaningful(f: &FunctionDecl) -> bool {
    if !f.params.is_empty() || f.ret.is_some() || f.body.tail.is_some() {
        return true;
    }
    for stmt in &f.body.stmts {
        use probably_syntax::Stmt;
        match stmt {
            Stmt::Let { .. }
            | Stmt::Return { .. }
            | Stmt::If(_)
            | Stmt::For { .. }
            | Stmt::While { .. }
            | Stmt::Break(_)
            | Stmt::Continue(_)
            | Stmt::Block(_) => return true,
            Stmt::Expr { expr, .. } => {
                if expression_meaningful(expr) {
                    return true;
                }
            }
            Stmt::Empty(_) => {}
        }
    }
    false
}

/// A program is "meaningful" source when it does something beyond evaluating
/// bare, unknown identifiers.  Prose like `hello world` therefore falls through
/// to structural analysis, while `print("hi")` or `let x = 1 + 2` does not.
fn program_meaningful(program: &Program) -> bool {
    for item in &program.items {
        match item {
            Item::Function(f) => {
                if !f.synthesized || function_meaningful(f) {
                    return true;
                }
            }
            Item::Struct(_) | Item::Impl(_) => return true,
        }
    }
    false
}

/// Convenience used by tests and by `--explain`.
pub fn inferred_int_or_float(ty: &Type) -> bool {
    ty.is_numeric()
}

/// Re-exported so callers can drive signature inference directly if desired.
pub fn signatures_for(program: &Program) -> Vec<crate::sig::Signature> {
    let mut repairs = Vec::new();
    let mut sigs = crate::sig::collect_signatures(program, &mut repairs, 2);
    let mut budget = Budget::new(u64::MAX);
    let mut warnings = Vec::new();
    infer_signatures(
        program,
        &mut sigs,
        2,
        &mut budget,
        &mut repairs,
        &mut warnings,
    );
    sigs
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compile(src: &[u8]) -> CompileOutput {
        compile_bytes("test.pb", src, &CompileOptions::default())
    }

    #[test]
    fn equal_candidate_scores_keep_generation_order_and_drop_duplicates() {
        let candidate = |value| Candidate {
            source: format!("fn main() {{ print({value}) }}"),
            kind: InterpretationKind::Synthesized,
            interpretation: Interpretation::new(InterpretationKind::Synthesized, 75, "test", 85),
        };
        let (chosen, probes) = rank_single(
            analyze::candidates(b"plain words"),
            vec![candidate(1), candidate(1), candidate(2)],
            &CompileOptions {
                inference_level: 3,
                ..CompileOptions::default()
            },
            &mut Budget::new(100),
        );
        assert_eq!(chosen.source, candidate(1).source);
        assert_eq!(probes, 4);
    }

    #[test]
    fn canonical_source_is_canonical() {
        let out = compile(b"fn main() {\n    print(\"hello\")\n}\n");
        assert_eq!(out.interpretation.kind, InterpretationKind::Canonical);
        assert!(out.source.contains("fn main"));
        assert_eq!(out.source, pretty_program_with_files(&out.program, true));
    }

    #[test]
    fn empty_input_compiles() {
        let out = compile(b"");
        assert_eq!(out.interpretation.kind, InterpretationKind::Empty);
        assert!(out.module.entry_function().name.contains("main"));
        let run = probably_ir::run(&out.module, &ExecLimits::default());
        assert!(run.succeeded());
        assert!(run.output.contains("empty"));
    }

    #[test]
    fn binary_input_compiles_and_runs() {
        let bytes: Vec<u8> = (0..=255).collect();
        let out = compile(&bytes);
        assert!(out.interpretation.kind.is_structural());
        let run = probably_ir::run(&out.module, &ExecLimits::default());
        assert!(run.succeeded(), "{:?}", run.error);
        assert!(!run.output.is_empty());
    }

    #[test]
    fn all_bytes_compile() {
        for b in 0..=255u8 {
            let out = compile(&[b]);
            assert!(!out.module.functions.is_empty());
            let run = probably_ir::run(&out.module, &ExecLimits::tiny());
            assert!(run.succeeded(), "byte {b}: {:?}", run.error);
        }
    }

    #[test]
    fn typo_source_is_repaired() {
        let out = compile(b"fn main() {\n    prnt(\"hi\")\n}\n");
        let run = probably_ir::run(&out.module, &ExecLimits::default());
        assert!(run.succeeded(), "{:?}", run.error);
        assert!(run.output.contains("hi"));
        assert!(out.repairs.iter().any(|r| r.message.contains("prnt")));
    }

    #[test]
    fn arithmetic_and_loops_run() {
        let src = br#"fn main() {
    let mut total = 0
    for i in 0..10 {
        total += i
    }
    print(total)
}
"#;
        let out = compile(src);
        let run = probably_ir::run(&out.module, &ExecLimits::default());
        assert!(run.succeeded(), "{:?}", run.error);
        assert_eq!(run.output.trim(), "45");
    }

    #[test]
    fn functions_and_strings_run() {
        let src = br#"fn greet(name: str) -> str {
    return "hello " + name
}

fn main() {
    print(greet("world"))
}
"#;
        let out = compile(src);
        let run = probably_ir::run(&out.module, &ExecLimits::default());
        assert!(run.succeeded(), "{:?}", run.error);
        assert_eq!(run.output.trim(), "hello world");
    }

    #[test]
    fn directory_combined_program_runs() {
        let files = vec![
            SourceFile::from_bytes("a.pb", b"fn helper() {\n    print(\"a\")\n}\n".to_vec()),
            SourceFile::from_bytes("b.pb", b"fn main() {\n    helper()\n}\n".to_vec()),
        ];
        let out = compile_sources(files, &CompileOptions::default()).unwrap();
        let run = probably_ir::run(&out.module, &ExecLimits::default());
        assert!(run.succeeded(), "{:?}", run.error);
        assert_eq!(run.output.trim(), "a");
        assert_eq!(out.interpretation.kind, InterpretationKind::Directory);
    }

    #[test]
    fn inference_levels_are_distinct() {
        let src = b"fn id(x) {\n    return x\n}\nfn main() {\n    print(id(3))\n}\n";
        let mut outputs = Vec::new();
        for level in 0..=3 {
            let opts = CompileOptions {
                inference_level: level,
                ..CompileOptions::default()
            };
            let out = compile_bytes("x.pb", src, &opts);
            let run = probably_ir::run(&out.module, &ExecLimits::default());
            assert!(run.succeeded(), "level {level}: {:?}", run.error);
            outputs.push(run.output);
        }
        // Level 0 performs no inference, so the untyped function returns unit.
        assert_eq!(outputs[0].trim(), "()");
        // Local inference (level 1) recovers the integer return value.
        assert_eq!(outputs[1].trim(), "3");
        // Whole-program inference and candidate ranking agree here.
        assert_eq!(outputs[2], outputs[1]);
        assert_eq!(outputs[3], outputs[2]);
    }

    #[test]
    fn level_two_infers_parameter_from_calls() {
        let src = b"fn id(x) {\n    return x\n}\nfn main() {\n    print(id(\"hello\"))\n}\n";
        let local_opts = CompileOptions {
            inference_level: 1,
            ..CompileOptions::default()
        };
        let local = compile_bytes("x.pb", src, &local_opts);
        let local_run = probably_ir::run(&local.module, &ExecLimits::default());
        assert!(local_run.succeeded(), "{:?}", local_run.error);
        let whole_opts = CompileOptions {
            inference_level: 2,
            ..CompileOptions::default()
        };
        let whole = compile_bytes("x.pb", src, &whole_opts);
        let whole_run = probably_ir::run(&whole.module, &ExecLimits::default());
        assert!(whole_run.succeeded(), "{:?}", whole_run.error);
        assert_eq!(whole_run.output.trim(), "hello");
        assert_ne!(local_run.output, whole_run.output);
    }
}
