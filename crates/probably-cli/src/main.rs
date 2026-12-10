//! The `probably` command line interface.

use probably_compiler::{compile_bytes, compile_path, CompileOptions, CompileOutput};
use probably_ir::ExecLimits;
use std::io::{IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const HELP: &str = "\
probably - compile every byte sequence

USAGE:
    probably [OPTIONS] [INPUT]

INPUT is a file or a directory.  `-` (or no INPUT when stdin is piped) reads
standard input.  Directories are compiled deterministically and recursively.

OPTIONS:
    -o, --output PATH        Write a native executable to PATH
        --emit-source        Print reconstructed source for the selected interpretation
        --emit-recovered     Print the source-backed layout recovery
        --emit-ir            Print the strict textual IR
        --explain            Print the interpretation, evidence and statistics
        --run                Interpret the program and print its output
        --inference-budget N  Inference work budget (default 100000)
    -I0                      Minimal delimiter/keyword recovery only
    -I1                      Local identifier and semantic repair
    -I2                      Whole-program inference (default)
    -I3                      Bounded candidate ranking and evaluation
    -h, --help               Print this help
    -V, --version            Print the version

By default a native executable is written to `a.out`.  If an inspection mode is
selected (--emit-source, --emit-recovered, --emit-ir, --explain, --run) no executable is written
unless -o is also given.

Environment:
    CC                       C compiler used to link native executables

EXAMPLES:
    probably hello.pb
    probably program.pb --run
    probably program.pb --emit-ir --explain
    probably images/ -o gallery
";

#[derive(Default)]
struct Args {
    input: Option<String>,
    output: Option<PathBuf>,
    emit_source: bool,
    emit_recovered: bool,
    emit_ir: bool,
    explain: bool,
    run: bool,
    inference_budget: Option<u64>,
    inference_level: Option<u8>,
    help: bool,
    version: bool,
}

fn main() -> ExitCode {
    let args = match parse_args(std::env::args().skip(1)) {
        Ok(args) => args,
        Err(message) => {
            eprintln!("probably: {message}");
            eprintln!("try `probably --help`");
            return ExitCode::from(2);
        }
    };
    if args.help {
        print!("{HELP}");
        return ExitCode::SUCCESS;
    }
    if args.version {
        println!("probably {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }
    match run(args) {
        Ok(code) => code,
        Err(message) => {
            eprintln!("probably: {message}");
            ExitCode::from(1)
        }
    }
}

fn run(args: Args) -> Result<ExitCode, String> {
    let mut options = CompileOptions::default();
    if let Some(level) = args.inference_level {
        options.inference_level = level;
    }
    if let Some(budget) = args.inference_budget {
        options.inference_budget = budget;
    }

    let output = compile_input(args.input.as_deref(), &options)?;
    report(&output);

    let inspection =
        args.emit_source || args.emit_recovered || args.emit_ir || args.explain || args.run;
    let wants_executable = args.output.is_some() || !inspection;

    let mut stdout = std::io::stdout().lock();

    if args.emit_source {
        write!(stdout, "{}", output.source).map_err(|e| e.to_string())?;
    }
    if args.emit_recovered {
        if let Some(recovery) = &output.interpretation.recovery {
            for statement in &recovery.statements {
                writeln!(
                    stdout,
                    "[source {} bytes {}..{}; scope {}] {}{}",
                    statement.region.source,
                    statement.region.bytes.start,
                    statement.region.bytes.end,
                    statement.scope.as_deref().unwrap_or("<top-level>"),
                    " ".repeat(statement.indent.min(128)),
                    statement.spelling
                )
                .map_err(|e| e.to_string())?;
                for call in &statement.calls {
                    use probably_compiler::recovery::ArgumentKind;
                    write!(stdout, "  call {}", format_region(&call.callee))
                        .map_err(|e| e.to_string())?;
                    if let Some(receiver) = &call.receiver {
                        write!(stdout, ", receiver {}", format_region(receiver))
                            .map_err(|e| e.to_string())?;
                    }
                    for argument in &call.arguments {
                        let role = match &argument.kind {
                            ArgumentKind::Positional => "positional".to_owned(),
                            ArgumentKind::Named(name) => format!("named {}", format_region(name)),
                            ArgumentKind::Spread => "spread".to_owned(),
                            ArgumentKind::NamedSpread => "named spread".to_owned(),
                        };
                        write!(stdout, ", {role} value {}", format_region(&argument.value))
                            .map_err(|e| e.to_string())?;
                    }
                    writeln!(stdout).map_err(|e| e.to_string())?;
                }
                if let Some(decision) = &statement.decision {
                    use probably_compiler::recovery::ProjectionDecision;
                    let detail = match decision {
                        ProjectionDecision::OmittedCall => {
                            "omitted standalone call with unresolved effects"
                        }
                        ProjectionDecision::ReconstructedArray => {
                            "reconstructed integer array for a recovered consumer"
                        }
                    };
                    writeln!(stdout, "  projection: {detail}").map_err(|e| e.to_string())?;
                } else if statement.projected {
                    writeln!(stdout, "  projection: recovered computation")
                        .map_err(|e| e.to_string())?;
                }
                if let Some(dependency) = &statement.blocked_by {
                    writeln!(
                        stdout,
                        "  withheld: depends on {} defined at {}",
                        dependency.name,
                        format_region(&dependency.definition)
                    )
                    .map_err(|e| e.to_string())?;
                }
                if !statement.unresolved.is_empty() {
                    writeln!(stdout, "  unresolved: {}", statement.unresolved.join(", "))
                        .map_err(|e| e.to_string())?;
                }
            }
        }
    }
    if args.emit_ir {
        write!(stdout, "{}", probably_ir::print_module(&output.module))
            .map_err(|e| e.to_string())?;
    }
    if args.explain {
        explain(&output);
    }

    if args.run {
        let run = probably_ir::run(&output.module, &ExecLimits::default());
        write!(stdout, "{}", run.output).map_err(|e| e.to_string())?;
        stdout.flush().map_err(|e| e.to_string())?;
        if let Some(error) = run.error {
            eprintln!("probably: runtime error: {error}");
            return Ok(ExitCode::from(3));
        }
    }
    stdout.flush().map_err(|e| e.to_string())?;

    if wants_executable {
        let target = args.output.unwrap_or_else(|| PathBuf::from("a.out"));
        probably_codegen::emit_executable(&output.module, &target).map_err(|e| e.to_string())?;
        if !inspection {
            eprintln!("probably: wrote {}", target.display());
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn compile_input(input: Option<&str>, options: &CompileOptions) -> Result<CompileOutput, String> {
    match input {
        Some("-") | None => {
            let mut bytes = Vec::new();
            if input.is_none() && std::io::stdin().is_terminal() {
                return Err("no input (pass a file, a directory, or pipe source to stdin)".into());
            }
            std::io::stdin()
                .read_to_end(&mut bytes)
                .map_err(|e| format!("could not read stdin: {e}"))?;
            Ok(compile_bytes("<stdin>", &bytes, options))
        }
        Some(path) => compile_path(Path::new(path), options).map_err(|e| e.to_string()),
    }
}

fn report(output: &CompileOutput) {
    for repair in &output.repairs {
        eprintln!(
            "warning: repair [{}; cost {}] at {}: {}",
            repair.kind.label(),
            repair.cost,
            repair.span.location(),
            repair.message
        );
    }
    for warning in &output.warnings {
        eprintln!("note at {}: {}", warning.span.location(), warning.message);
    }
}

fn format_region(region: &probably_compiler::structure::Region) -> String {
    format!(
        "source {} bytes {}..{}",
        region.source, region.bytes.start, region.bytes.end
    )
}

fn explain(output: &CompileOutput) {
    let stats = &output.stats;
    let interpretation = &output.interpretation;
    eprintln!("probably: interpretation");
    eprintln!("  kind:        {}", interpretation.kind.label());
    eprintln!("  confidence:  {}%", interpretation.confidence);
    eprintln!("  summary:     {}", interpretation.summary);
    if !interpretation.evidence.is_empty() {
        eprintln!("  evidence:");
        for evidence in &interpretation.evidence {
            eprintln!("    - {evidence}");
        }
    }
    for evidence in &interpretation.provenance {
        let ranges: Vec<_> = evidence
            .regions
            .iter()
            .map(|r| {
                format!(
                    "source {} bytes {}..{}",
                    r.source, r.bytes.start, r.bytes.end
                )
            })
            .collect();
        eprintln!(
            "    - {} ({:?}): {} [{}]",
            evidence.construct,
            evidence.origin,
            evidence.relationship,
            ranges.join(", ")
        );
    }
    if let Some(recovery) = &interpretation.recovery {
        eprintln!("  layout statements: {}", recovery.statements.len());
        eprintln!("  projected statements: {}", recovery.projected_statements);
        eprintln!(
            "  withheld statements: {}",
            recovery.statements.len() - recovery.projected_statements
        );
        eprintln!(
            "  unsupported statements: {}",
            recovery.unsupported_statements
        );
        eprintln!(
            "  statements with unresolved calls: {}",
            recovery.unresolved_calls
        );
        eprintln!("  withheld functions: {}", recovery.withheld_functions);
        eprintln!("  withheld control headers: {}", recovery.withheld_control);
        let blocked = recovery
            .statements
            .iter()
            .filter(|stmt| stmt.blocked_by.is_some())
            .count();
        eprintln!("  dependency-blocked regions: {blocked}");
        eprintln!("  recorded literals: {}", recovery.literals.len());
    }
    eprintln!("  units:       {}", output.units.len());
    for unit in &output.units {
        eprintln!(
            "    - {}: {} bytes, {}, {} function(s)",
            unit.name,
            unit.bytes,
            unit.kind.label(),
            unit.functions
        );
    }
    eprintln!("probably: statistics");
    eprintln!("  files:            {}", stats.files);
    eprintln!("  input bytes:      {}", stats.input_bytes);
    eprintln!("  functions:        {}", stats.functions);
    eprintln!("  repairs:          {}", stats.repairs);
    eprintln!("  warnings:         {}", stats.warnings);
    eprintln!("  inferred funcs:   {}", stats.inferred_functions);
    eprintln!("  evidence items:   {}", stats.structural_evidence);
    eprintln!("  candidates run:   {}", stats.interpreted_candidates);
    eprintln!(
        "  inference budget: {}/{}",
        stats.budget_spent, stats.budget_total
    );
}

fn parse_args(mut args: impl Iterator<Item = String>) -> Result<Args, String> {
    let mut parsed = Args::default();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => parsed.help = true,
            "-V" | "--version" => parsed.version = true,
            "--emit-source" => parsed.emit_source = true,
            "--emit-recovered" => parsed.emit_recovered = true,
            "--emit-ir" => parsed.emit_ir = true,
            "--explain" => parsed.explain = true,
            "--run" => parsed.run = true,
            "-o" | "--output" => {
                let value = args.next().ok_or("missing value for -o")?;
                parsed.output = Some(PathBuf::from(value));
            }
            "--inference-budget" => {
                let value = args.next().ok_or("missing value for --inference-budget")?;
                parsed.inference_budget = Some(
                    value
                        .parse::<u64>()
                        .map_err(|_| format!("invalid inference budget `{value}`"))?,
                );
            }
            "-I0" | "-I1" | "-I2" | "-I3" => {
                parsed.inference_level = Some(arg.as_bytes()[2] - b'0');
            }
            _ if arg.starts_with("--output=") => {
                parsed.output = Some(PathBuf::from(&arg["--output=".len()..]));
            }
            _ if arg.starts_with("--inference-budget=") => {
                let value = &arg["--inference-budget=".len()..];
                parsed.inference_budget = Some(
                    value
                        .parse::<u64>()
                        .map_err(|_| format!("invalid inference budget `{value}`"))?,
                );
            }
            _ if arg.starts_with("-I") && arg.len() > 2 => {
                return Err(format!("invalid inference level `{arg}` (use -I0..-I3)"));
            }
            _ if arg.starts_with('-') && arg != "-" => {
                return Err(format!("unknown option `{arg}`"));
            }
            _ => {
                if parsed.input.is_some() {
                    return Err(format!("unexpected extra input `{arg}`"));
                }
                parsed.input = Some(arg);
            }
        }
    }
    Ok(parsed)
}
