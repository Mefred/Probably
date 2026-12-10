//! Universal-compilation integration tests.
//!
//! These tests treat the compiler as a total function from bytes to a verified,
//! runnable module.  They intentionally include hostile, malformed and
//! non-textual inputs.

use probably_compiler::{
    compile_bytes, compile_path, compile_sources, CompileOptions, CompileOutput, InterpretationKind,
};
use probably_ir::{print_module, run, verify, ExecLimits};
use probably_syntax::SourceFile;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

fn compile(bytes: &[u8]) -> CompileOutput {
    compile_bytes("test.pb", bytes, &CompileOptions::default())
}

fn compile_level(bytes: &[u8], level: u8) -> CompileOutput {
    let options = CompileOptions {
        inference_level: level,
        ..CompileOptions::default()
    };
    compile_bytes("test.pb", bytes, &options)
}

fn assert_verified(output: &CompileOutput) {
    if let Err(errors) = verify(&output.module) {
        panic!(
            "IR verification failed: {errors:?}\nreconstructed source:\n{}",
            output.source
        );
    }
}

fn assert_runs(output: &CompileOutput, limits: &ExecLimits) -> String {
    assert_verified(output);
    let result = run(&output.module, limits);
    assert!(
        result.succeeded(),
        "runtime failed: {:?}\nsource:\n{}",
        result.error,
        output.source
    );
    result.output
}

fn temp_dir(name: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "probably-universal-{}-{name}-{n}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        // xorshift64*, deterministic across platforms.
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn bytes(&mut self, len: usize) -> Vec<u8> {
        (0..len).map(|_| (self.next() >> 24) as u8).collect()
    }
}

#[test]
fn every_single_byte_is_total() {
    for b in 0..=255u8 {
        let out = compile(&[b]);
        assert_verified(&out);
        assert!(!out.module.functions.is_empty(), "byte {b}");
        assert_runs(&out, &ExecLimits::tiny());
    }
}

#[test]
fn random_binary_sweep_is_total() {
    let mut rng = Rng(0x1234_5678_9abc_def0);
    let lengths = [
        1usize, 2, 3, 7, 8, 15, 16, 31, 32, 63, 64, 127, 255, 511, 1024,
    ];
    for &len in &lengths {
        for case in 0..3 {
            let bytes = rng.bytes(len);
            let out = compile(&bytes);
            assert_verified(&out);
            assert_runs(&out, &ExecLimits::tiny());
            assert!(
                !out.source.is_empty(),
                "empty reconstruction for {len}-byte case {case}"
            );
        }
    }
}

#[test]
fn repeated_and_periodic_inputs_compile() {
    let patterns: &[&[u8]] = &[
        b"\x00",
        b"\xff",
        b"AB",
        b"abc",
        b"\x00\x01\x02\x03",
        b"probably",
        b"fn main() {}",
    ];
    for pattern in patterns {
        let mut bytes = Vec::new();
        while bytes.len() < 2048 {
            bytes.extend_from_slice(pattern);
        }
        let out = compile(&bytes);
        assert_verified(&out);
        assert_runs(&out, &ExecLimits::tiny());
    }
}

#[test]
fn common_binary_containers_are_recognized() {
    let fixtures: &[(&str, Vec<u8>, &str)] = &[
        (
            "png",
            {
                let mut b = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
                b.extend_from_slice(&[0, 0, 0, 3, 0, 0, 0, 4, 8, 2, 0, 0, 0]);
                b
            },
            "png",
        ),
        ("gif", b"GIF89a\x03\x00\x04\x00\x00\x00\x00".to_vec(), "gif"),
        (
            "jpeg",
            vec![0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10, b'J', b'F'],
            "jpeg",
        ),
        ("pdf", b"%PDF-1.7\n1 0 obj\n<<>>\nendobj\n".to_vec(), "pdf"),
        ("zip", b"PK\x03\x04\x14\x00\x00\x00\x00\x00".to_vec(), "zip"),
        (
            "elf",
            {
                let mut b = b"\x7fELF\x02\x01\x01\x00".to_vec();
                b.extend_from_slice(&[0u8; 64]);
                b
            },
            "elf",
        ),
        (
            "bmp",
            {
                let mut b = b"BM".to_vec();
                b.extend_from_slice(&[0; 24]);
                b
            },
            "bmp",
        ),
        (
            "wav",
            {
                let mut b = b"RIFF\x24\x00\x00\x00WAVEfmt ".to_vec();
                b.extend_from_slice(&[0; 16]);
                b
            },
            "wav",
        ),
        ("mp3", b"ID3\x04\x00\x00\x00\x00\x00\x00".to_vec(), "mp3"),
    ];
    for (name, bytes, signature) in fixtures {
        let out = compile(bytes);
        assert_eq!(
            out.interpretation.kind,
            InterpretationKind::HeaderStructural,
            "{name}: {:?}",
            out.interpretation.summary
        );
        assert!(
            out.interpretation
                .evidence
                .iter()
                .any(|e| e.contains(signature)),
            "{name} evidence: {:?}",
            out.interpretation.evidence
        );
        assert_runs(&out, &ExecLimits::tiny());
    }
}

#[test]
fn invalid_utf8_in_source_is_preserved_byte_natively() {
    let mut source = b"fn main() {\n    print(\"ok ".to_vec();
    source.extend_from_slice(&[0xff, 0xfe, 0x80]);
    source.extend_from_slice(b"\")\n}\n");
    let out = compile(&source);
    assert_verified(&out);
    let output = assert_runs(&out, &ExecLimits::default());
    assert!(output.contains("ok "), "{output:?}");
}

#[test]
fn malformed_sources_are_repaired_into_runnable_programs() {
    let cases: &[&[u8]] = &[
        b"fn main {\n    print(1)\n",
        b"fn main() {\n    let x = [1, 2, 3\n    print(x[1])\n",
        b"fn main() {\n    let x 10\n    print(x)\n}\n",
        b"fn main() {\n    print(missing_name)\n}\n",
        b"fn f(a: int) { print(a) }\nfn main() { f(1, 2, 3) }\n",
        b"fn f() -> int { }\nfn main() { print(f()) }\n",
        b"fn main() {\n    let x: int = \"text\"\n    print(x)\n}\n",
        b"fn main() {\n    if true { print(1) } else { print(2) }\n",
        b"fnn main() {\n    pritn(\"typo\")\n}\n",
        b"fn main() {\n    for i in 0..4 { prnt(i) }\n",
        b"def main():\n    print(42)\n",
        b"print(1)\nprint(2)\n",
    ];
    for (i, source) in cases.iter().enumerate() {
        let out = compile(source);
        assert_verified(&out);
        assert_runs(&out, &ExecLimits::default());
        assert!(
            !out.source.is_empty(),
            "case {i} produced empty reconstruction"
        );
    }
}

#[test]
fn prose_with_accidental_keywords_prefers_text_interpretation() {
    let source =
        b"The quick brown fox jumps over the lazy dog.\nProbably this is prose, not source code.\n";
    let out = compile(source);
    assert_eq!(
        out.interpretation.kind,
        InterpretationKind::TextStructural,
        "summary: {}",
        out.interpretation.summary
    );
    assert_runs(&out, &ExecLimits::default());
}

#[test]
fn contradictory_and_duplicate_declarations_still_compile() {
    let cases: &[&[u8]] = &[
        b"fn f() -> int { return 1 }\nfn f() -> str { return \"x\" }\nfn main() { print(f()) }\n",
        b"fn main() { print(1) }\nfn main() { print(2) }\n",
        b"struct Point { x: int }\nfn main() { print(\"structs parsed\") }\n",
        b"impl Point { fn x(self) -> int { return 1 } }\nfn main() { print(2) }\n",
    ];
    for source in cases {
        let out = compile(source);
        assert_verified(&out);
        assert_runs(&out, &ExecLimits::default());
    }
}

#[test]
fn canonical_programs_are_stable_across_inference_levels() {
    let source = br#"fn add(a: int, b: int) -> int {
    return a + b
}

fn main() {
    let values = [1, 2, 3, 4]
    let mut total = 0
    for i in 0..len(values) {
        total += values[i]
    }
    let message = "total: " + str(total + add(1, 1))
    print(message)
}
"#;
    let mut outputs = Vec::new();
    for level in 0..=3 {
        let out = compile_level(source, level);
        assert_eq!(out.interpretation.kind, InterpretationKind::Canonical);
        outputs.push(assert_runs(&out, &ExecLimits::default()));
    }
    for output in &outputs[1..] {
        assert_eq!(
            output, &outputs[0],
            "inference level changed canonical semantics"
        );
    }
}

#[test]
fn compilation_is_deterministic() {
    let source = b"fn main() {\n    let mut n = 0\n    for i in 0..8 { n += i }\n    print(n)\n}\n";
    let first = compile(source);
    let first_ir = print_module(&first.module);
    for _ in 0..5 {
        let next = compile(source);
        assert_eq!(next.source, first.source);
        assert_eq!(print_module(&next.module), first_ir);
        assert_eq!(next.interpretation.summary, first.interpretation.summary);
    }

    let mut rng = Rng(99);
    let binary = rng.bytes(300);
    let first = compile(&binary);
    let first_ir = print_module(&first.module);
    let next = compile(&binary);
    assert_eq!(print_module(&next.module), first_ir);
}

#[test]
fn directory_compilation_resolves_files_and_is_deterministic() {
    let dir = temp_dir("directory");
    std::fs::create_dir_all(dir.join("nested")).unwrap();
    std::fs::write(
        dir.join("a.pb"),
        b"fn helper() {\n    print(\"helper\")\n}\n",
    )
    .unwrap();
    std::fs::write(dir.join("nested/b.pb"), b"fn main() {\n    helper()\n}\n").unwrap();
    std::fs::write(dir.join("notes.txt"), b"some notes\nwith words\n").unwrap();
    std::fs::write(dir.join("image.png"), b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR").unwrap();

    let first = compile_path(&dir, &CompileOptions::default()).unwrap();
    let second = compile_path(&dir, &CompileOptions::default()).unwrap();
    assert_eq!(first.source, second.source);
    assert_eq!(print_module(&first.module), print_module(&second.module));
    assert_eq!(first.interpretation.kind, InterpretationKind::Directory);
    let names: Vec<_> = first.units.iter().map(|u| u.name.as_str()).collect();
    let mut sorted = names.clone();
    sorted.sort_unstable();
    assert_eq!(names, sorted, "units are not in deterministic order");
    for unit in &first.units {
        assert!(unit.functions >= 1, "unit {} had no functions", unit.name);
    }
    let output = assert_runs(&first, &ExecLimits::default());
    assert!(output.contains("helper"), "{output:?}");

    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn directory_discovery_ignores_symlinks() {
    use std::os::unix::fs::symlink;

    let dir = temp_dir("symlinks");
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    std::fs::write(dir.join("sub/main.pb"), b"fn main() { print(1) }\n").unwrap();
    symlink(&dir, dir.join("sub/loop")).unwrap();
    symlink(dir.join("sub/main.pb"), dir.join("alias.pb")).unwrap();

    let out = compile_path(&dir, &CompileOptions::default()).unwrap();
    assert_runs(&out, &ExecLimits::default());
    assert!(
        out.warnings
            .iter()
            .any(|w| w.message.contains("symbolic link")),
        "expected symlink warnings, got {:?}",
        out.warnings
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn empty_directory_is_an_environmental_error() {
    let dir = temp_dir("empty-dir");
    let result = compile_path(&dir, &CompileOptions::default());
    assert!(result.is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn compile_sources_accepts_duplicate_file_names() {
    let files = vec![
        SourceFile::from_bytes("one/a.pb", b"fn helper() { print(\"one\") }\n".to_vec()),
        SourceFile::from_bytes("two/a.pb", b"fn helper() { print(\"two\") }\n".to_vec()),
        SourceFile::from_bytes("main.pb", b"fn main() { helper() }\n".to_vec()),
    ];
    let out = compile_sources(files, &CompileOptions::default()).unwrap();
    assert_runs(&out, &ExecLimits::default());
}

#[test]
fn source_paths_are_never_executed() {
    // A shell script and an ELF header are just bytes: the compiler must treat
    // them as source/structural data, never run them.
    let dir = temp_dir("no-exec");
    let script = dir.join("script.sh");
    let marker = dir.join("marker");
    let text = format!("#!/bin/sh\ntouch {}\n", marker.display());
    std::fs::write(&script, text.as_bytes()).unwrap();
    let out = compile_path(&script, &CompileOptions::default()).unwrap();
    assert_verified(&out);
    // The script may parse into arithmetic with a division by zero; either way
    // it is only ever analysed, and execution is bounded by the interpreter.
    let _ = run(&out.module, &ExecLimits::tiny());
    assert!(!Path::new(&marker).exists(), "input was executed");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn runaway_recursion_is_bounded_at_runtime() {
    let out = compile(b"fn main() {\n    main()\n}\n");
    assert_verified(&out);
    let result = run(&out.module, &ExecLimits::default());
    assert!(!result.succeeded());
    assert_eq!(
        result.error,
        Some(probably_ir::RuntimeError::CallDepthLimit)
    );
}

const AFFINE_RECORDS: &[u8] = b"1,10\n2,20\n3,30\n4,40\n";
const BINARY_RECORDS: &[u8] = &[
    255, 141, 1, 4, 255, 141, 2, 6, 255, 141, 3, 4, 255, 141, 4, 6,
];

#[test]
fn structural_synthesis_recovers_distinct_operations() {
    let numeric = compile(AFFINE_RECORDS);
    let binary = compile(BINARY_RECORDS);
    assert_eq!(numeric.interpretation.kind, InterpretationKind::Synthesized);
    assert_eq!(binary.interpretation.kind, InterpretationKind::Synthesized);
    assert!(numeric.source.contains("10 + index * (10)"));
    assert!(binary.source.contains("if field_3 == 0"));
    assert_eq!(
        assert_runs(&numeric, &ExecLimits::default()),
        "1\n10\n2\n20\n3\n30\n4\n40\n"
    );
    assert_eq!(
        assert_runs(&binary, &ExecLimits::default()),
        "255\n141\n1\n4\n255\n141\n2\n6\n255\n141\n3\n4\n255\n141\n4\n6\n"
    );
    assert_ne!(instruction_shape(&numeric), instruction_shape(&binary));
    let competing = compile_level(BINARY_RECORDS, 3);
    assert_verified(&competing);
    assert!(competing.stats.interpreted_candidates >= 2);
    assert_eq!(
        competing.interpretation.evidence,
        compile_level(BINARY_RECORDS, 3).interpretation.evidence
    );
}

fn instruction_shape(output: &CompileOutput) -> Vec<Vec<String>> {
    output
        .module
        .functions
        .iter()
        .map(|function| {
            function
                .blocks
                .iter()
                .map(|block| {
                    let mut shape = format!("{:?}", std::mem::discriminant(&block.term));
                    for instr in &block.instrs {
                        shape.push_str(&format!("{:?}", std::mem::discriminant(instr)));
                    }
                    shape
                })
                .collect()
        })
        .collect()
}

#[test]
fn regional_locality_tracks_edits_without_changing_other_operations() {
    let original = "- zero\n- one\n- two\n\n~ context ~\n\n1,10\n2,20\n3,30\n4,40\n\n```\nfn main() { print(900) }\n```\n";
    let first = compile(original.as_bytes());
    let shape = instruction_shape(&first);
    assert!(first.source.contains("embedded_0"));
    for changed in [
        original.replace("zero", "hero"),
        original.replace("zero", "zeros"),
        original.replace("zero", "zer"),
        original.replace("context", "contexts"),
    ] {
        let second = compile(changed.as_bytes());
        assert_verified(&second);
        assert_eq!(shape, instruction_shape(&second));
        let evidence = |out: &CompileOutput| {
            out.interpretation
                .provenance
                .iter()
                .find(|e| e.construct == "row_1.field_1")
                .unwrap()
                .clone()
        };
        let a = evidence(&first);
        let b = evidence(&second);
        assert_eq!(a.relationship, b.relationship);
        for (left, right) in a.regions.iter().zip(b.regions.iter()) {
            assert_eq!(left.source, right.source);
            assert_eq!(&original[left.bytes.clone()], &changed[right.bytes.clone()]);
        }
    }
    let changed = compile(original.replace("3,30", "3,31").as_bytes());
    assert_ne!(shape, instruction_shape(&changed));
    assert_eq!(
        first.interpretation.provenance[..2],
        changed.interpretation.provenance[..2]
    );
}

#[test]
fn structural_budget_and_region_caps_are_enforced() {
    let bytes: String = (0..7000)
        .map(|i| format!("- alpha{i}\n- beta\n- gamma\n\n"))
        .collect();
    let minimal = compile_bytes(
        "records",
        bytes.as_bytes(),
        &CompileOptions {
            inference_budget: 0,
            ..CompileOptions::default()
        },
    );
    assert_verified(&minimal);
    assert_ne!(minimal.interpretation.kind, InterpretationKind::Synthesized);
    for (level, functions) in [(1, 3), (2, 9), (3, 17)] {
        let output = compile_level(bytes.as_bytes(), level);
        assert_verified(&output);
        assert_eq!(output.stats.functions, functions);
        assert!(output.stats.budget_spent <= output.stats.budget_total);
    }
}

#[test]
fn parser_limits_recover_from_adversarial_nesting() {
    for data in [
        b"(".repeat(10000),
        b"{".repeat(10000),
        b"a = ".repeat(10000),
    ] {
        let output = compile(&data);
        assert_verified(&output);
        assert!(output
            .warnings
            .iter()
            .any(|w| w.message.contains("parser nesting limit")));
    }
}

#[test]
fn layout_recovers_nested_scopes_literals_and_executable_round_trip() {
    let input = br#"def square(x):
    return x * x

for i in range(4):
    if i > 0:
        print(square(i))
print(r"\s+\n")
print("""alpha
beta""")
"#;
    for level in 1..=3 {
        let output = compile_level(input, level);
        assert_eq!(output.interpretation.kind, InterpretationKind::Repaired);
        let recovery = output.interpretation.recovery.as_ref().unwrap();
        assert_eq!(recovery.projected_statements, 7);
        assert!(recovery.literals.iter().any(|literal| literal.multiline));
        assert_eq!(
            assert_runs(&output, &ExecLimits::default()),
            "1\n4\n9\n\\s+\\n\nalpha\nbeta\n"
        );
        let replay = compile_level(output.source.as_bytes(), level);
        assert_eq!(
            assert_runs(&output, &ExecLimits::default()),
            assert_runs(&replay, &ExecLimits::default())
        );
    }
}

#[test]
fn benchmark_script_preserves_scopes_and_competes_with_literal_records() {
    let input = include_bytes!("../../../benchmarks/single_file.py");
    let output = compile(input);
    let recovered = output.interpretation.recovery.as_ref().unwrap();
    for (function, statement) in [
        ("normalize", "ir = re.sub"),
        ("run", "return subprocess.run"),
        ("measure", "durations = []"),
    ] {
        assert!(recovered
            .statements
            .iter()
            .any(|s| s.scope.as_deref() == Some(function)
                && s.indent >= 4
                && s.spelling.starts_with(statement)));
    }
    assert!(recovered
        .literals
        .iter()
        .any(|l| l.prefix == "r" && l.spelling.contains(r"\s")));
    assert!(recovered
        .statements
        .iter()
        .any(|s| s.unresolved.contains(&"variadic argument") && s.spelling.contains("*flags")));
    assert!(recovered
        .statements
        .iter()
        .any(|s| s.unresolved.contains(&"named argument") && s.spelling.contains("input=data")));
    assert!(recovered.unresolved_calls > 0);
    assert!(recovered.withheld_functions >= 3);
    assert_eq!(output.interpretation.kind, InterpretationKind::Synthesized);
    assert!(output.source.contains("10 + index * (10)"));
    assert!(output.source.contains("if field_3 == 0"));
    assert!(assert_runs(&output, &ExecLimits::default()).starts_with("1\n10\n2\n20\n"));
    assert_eq!(
        output.interpretation.recovery,
        compile(input).interpretation.recovery
    );
    assert_eq!(
        assert_runs(&output, &ExecLimits::default()),
        assert_runs(&compile(output.source.as_bytes()), &ExecLimits::default())
    );
}

#[test]
fn unresolved_layout_regions_can_compose_with_verified_code() {
    let input = br#"def compute(x):
    return x * x

def foreign(*items):
    result = service.run(items, capture=True)
    a, b = result
    if b in a:
        return custom"\s"

points = b"1,10\n2,20\n3,30\n4,40\n"
for i in range(3):
    print(compute(i))
"#;
    let output = compile(input);
    let recovery = output.interpretation.recovery.as_ref().unwrap();
    assert_eq!(recovery.withheld_functions, 1);
    assert_eq!(recovery.withheld_control, 1);
    assert!(recovery
        .statements
        .iter()
        .any(|s| s.unresolved.contains(&"membership") && !s.projected));
    assert!(recovery
        .literals
        .iter()
        .any(|l| l.prefix == "custom" && l.spelling.contains(r"\s")));
    assert!(output.source.contains("recovered_records()"));
    assert!(output.source.contains("compute(i)"));
    assert_eq!(
        assert_runs(&output, &ExecLimits::default()),
        "1\n10\n2\n20\n3\n30\n4\n40\n0\n1\n4\n"
    );
    let limited = compile_bytes(
        "budget",
        input,
        &CompileOptions {
            inference_budget: 0,
            ..CompileOptions::default()
        },
    );
    assert_verified(&limited);
    assert!(limited.interpretation.recovery.is_none());
}

#[test]
fn recovered_calls_use_source_ranges_for_nested_and_named_arguments() {
    use probably_compiler::recovery::ArgumentKind;

    let input = b"def invoke(data, *flags):\n    return service.worker.run(pair(1, 2), input=data, *flags, **options)\n";
    let output = compile(input);
    assert_verified(&output);
    let recovery = output.interpretation.recovery.unwrap();
    assert!(recovery.statements[0].calls.is_empty());
    let statement = &recovery.statements[1];
    assert_eq!(statement.scope.as_deref(), Some("invoke"));
    assert_eq!(statement.calls.len(), 2);
    let outer = &statement.calls[0];
    let spelling = |region: &probably_compiler::structure::Region| &input[region.bytes.clone()];
    assert_eq!(spelling(&outer.callee), b"service.worker.run");
    assert_eq!(
        spelling(outer.receiver.as_ref().unwrap()),
        b"service.worker"
    );
    assert_eq!(outer.arguments.len(), 4);
    assert_eq!(outer.arguments[0].kind, ArgumentKind::Positional);
    assert_eq!(spelling(&outer.arguments[0].value), b"pair(1, 2)");
    let ArgumentKind::Named(name) = &outer.arguments[1].kind else {
        panic!("expected a named argument");
    };
    assert_eq!(spelling(name), b"input");
    assert_eq!(spelling(&outer.arguments[1].value), b"data");
    assert_eq!(outer.arguments[2].kind, ArgumentKind::Spread);
    assert_eq!(spelling(&outer.arguments[2].value), b"flags");
    assert_eq!(outer.arguments[3].kind, ArgumentKind::NamedSpread);
    assert_eq!(spelling(&outer.arguments[3].value), b"options");
    assert_eq!(statement.calls[1].arguments.len(), 2);
}

#[test]
fn partial_layout_recovery_withholds_transitive_consumers_and_keeps_independent_work() {
    let input = b"def foreign():
    return service.fetch()

def dependent():
    return foreign()

def square(value):
    return value * value

value = 10
value = service.fetch()
a, b = service.lookup()
derived = value + 1
print(derived)
print(b)
print(dependent())
print(square(3))
";
    let output = compile(input);
    assert_eq!(assert_runs(&output, &ExecLimits::default()), "9\n");
    let recovery = output.interpretation.recovery.as_ref().unwrap();
    for (statement, name) in [
        ("def dependent():", "foreign"),
        ("derived = value + 1", "value"),
        ("print(derived)", "derived"),
        ("print(b)", "b"),
        ("print(dependent())", "dependent"),
    ] {
        let found = recovery
            .statements
            .iter()
            .find(|s| s.spelling == statement)
            .unwrap();
        assert!(!found.projected);
        let dependency = found.blocked_by.as_ref().unwrap();
        assert_eq!(dependency.name, name);
        assert_eq!(dependency.definition.source, 0);
        let spelling = &input[dependency.definition.bytes.clone()];
        assert!(spelling
            .windows(name.len())
            .any(|word| word == name.as_bytes()));
    }
    assert_eq!(
        assert_runs(&compile(output.source.as_bytes()), &ExecLimits::default()),
        "9\n"
    );
}

#[test]
fn composition_retains_computation_inside_a_partially_supported_function() {
    use probably_compiler::recovery::ProjectionDecision;

    let input = b"def calculate(x):
    doubled = x * 2
    external.log(doubled)
    return doubled + 1
print(calculate(10))
";
    let output = compile(input);
    assert_eq!(assert_runs(&output, &ExecLimits::default()), "21\n");
    let report = output.interpretation.recovery.as_ref().unwrap();
    assert_eq!(report.projected_statements, 4);
    assert_eq!(report.withheld_functions, 0);
    assert!(report.statements.iter().any(|s| {
        s.scope.as_deref() == Some("calculate")
            && !s.projected
            && s.decision == Some(ProjectionDecision::OmittedCall)
    }));
    assert!(output
        .interpretation
        .evidence
        .iter()
        .any(|e| e.contains("effects are unresolved")));
    assert!(output
        .interpretation
        .evidence
        .iter()
        .any(|e| e.starts_with("candidate score")));
    assert_eq!(
        assert_runs(&compile(output.source.as_bytes()), &ExecLimits::default()),
        "21\n"
    );

    let dependent = compile(
        b"def calculate(x):
    value = external.read(x)
    return value + 1
print(calculate(10))
",
    );
    assert_verified(&dependent);
    let report = dependent.interpretation.recovery.unwrap();
    assert_eq!(report.withheld_functions, 1);
    assert!(report
        .statements
        .iter()
        .any(|s| s.blocked_by.as_ref().is_some_and(|d| d.name == "calculate")));
    assert!(report.statements.iter().all(|s| s.decision.is_none()));
}

#[test]
fn source_bound_array_feeds_recovered_loop_and_is_local_to_its_use() {
    use probably_compiler::recovery::ProjectionDecision;

    let input = r#"values = b"10\n20\n30\n40\n"
total = 0
external.log(total)
for value in values:
    total += value
print(total)
"#;
    let output = compile(input.as_bytes());
    assert_eq!(assert_runs(&output, &ExecLimits::default()), "100\n");
    let report = output.interpretation.recovery.as_ref().unwrap();
    assert_eq!(
        report.statements[0].decision,
        Some(ProjectionDecision::ReconstructedArray)
    );
    let evidence = &output.interpretation.provenance[0];
    assert_eq!(evidence.regions.len(), 2);
    assert_eq!(
        &input[evidence.regions[1].bytes.clone()],
        "for value in values:"
    );
    assert!(output
        .source
        .contains("values[index] = (10) + index * (10)"));
    assert_eq!(
        assert_runs(&compile(output.source.as_bytes()), &ExecLimits::default()),
        "100\n"
    );

    let modified = input.replace("log(total)", "log(12345)");
    let local = compile(modified.as_bytes());
    assert_eq!(local.source, output.source);
    assert_eq!(print_module(&local.module), print_module(&output.module));
    let edited = input.replace(r"10\n20\n30\n40", r"20\n30\n40\n50");
    let shifted = compile(edited.as_bytes());
    assert_eq!(assert_runs(&shifted, &ExecLimits::default()), "140\n");
    assert!(shifted.source.contains("total += value"));
    assert_eq!(
        &shifted.source[shifted.source.find("fn main").unwrap()..],
        &output.source[output.source.find("fn main").unwrap()..]
    );
    for size in [0, input.len() as u64, input.len() as u64 + 50, 250] {
        let bounded = compile_bytes(
            "bounded",
            input.as_bytes(),
            &CompileOptions {
                inference_budget: size,
                ..CompileOptions::default()
            },
        );
        assert_verified(&bounded);
        assert!(bounded.stats.budget_spent <= size);
    }
}

#[test]
fn silent_canonical_program_has_no_speculative_layout_projection() {
    for level in 0..=3 {
        let output = compile_level(b"fn unused() {}\nfn main() { let value = 7 }\n", level);
        assert_eq!(output.interpretation.kind, InterpretationKind::Canonical);
        assert!(output.interpretation.recovery.is_none());
        assert_eq!(assert_runs(&output, &ExecLimits::default()), "");
    }
}

#[test]
fn flat_scripts_distinguish_side_effect_omission_from_missing_values() {
    let independent = compile(b"x = 10\nexternal.log(x)\nprint(x * 2)\n");
    assert_eq!(assert_runs(&independent, &ExecLimits::default()), "20\n");
    let dependent = compile(b"x = external.read()\nprint(x * 2)\n");
    assert_verified(&dependent);
    let recovery = dependent.interpretation.recovery.unwrap();
    assert_eq!(recovery.projected_statements, 0);
    assert_eq!(
        recovery.statements[1].blocked_by.as_ref().unwrap().name,
        "x"
    );
}

#[test]
fn composed_call_site_types_round_trip_without_signature_inference() {
    let output = compile(
        b"def scale(x):
    external.log(x)
    return x * 2.0
print(scale(1.25))
",
    );
    assert_eq!(assert_runs(&output, &ExecLimits::default()), "2.5\n");
    assert!(output.source.contains("fn scale(x: float) -> float"));
    let replay = compile_bytes(
        "replay",
        output.source.as_bytes(),
        &CompileOptions {
            inference_level: 0,
            inference_budget: 0,
            ..CompileOptions::default()
        },
    );
    assert_eq!(assert_runs(&replay, &ExecLimits::default()), "2.5\n");
}

#[test]
fn operation_recovery_preserves_arguments_at_every_level() {
    for level in 0..=3 {
        for (source, expected) in [
            ("print hello", "hello\n"),
            ("print hello world", "hello world\n"),
            ("print how are you doing?", "how are you doing?\n"),
            ("print(hello world)", "hello world\n"),
            ("print(hello world!)", "hello world!\n"),
            ("print \"hello\"", "hello\n"),
            ("print 42", "42\n"),
            ("print 5 + 5", "10\n"),
            ("print true", "true\n"),
            ("print café\tdu  matin?", "café\tdu  matin?\n"),
            ("let x = 42\nprint x", "42\n"),
            ("print hello\nprint goodbye", "hello\ngoodbye\n"),
            ("print(hello\nprint goodbye", "hello\ngoodbye\n"),
        ] {
            let output = compile_level(source.as_bytes(), level);
            assert_eq!(
                assert_runs(&output, &ExecLimits::default()),
                expected,
                "{source} at I{level}"
            );
            let replay = compile_level(output.source.as_bytes(), level);
            assert_eq!(assert_runs(&replay, &ExecLimits::default()), expected);
        }
    }
}

#[test]
fn signatures_drive_arguments_and_joint_repairs() {
    for (source, expected) in [
        ("pritn hello world", "hello world\n"),
        (
            "fn greet(name: str) { print(\"Hello, \" + name) }\ngreet Alice",
            "Hello, Alice\n",
        ),
        (
            "fn square(x: int) -> int { return x * x }\nprint square 5",
            "25\n",
        ),
        (
            "fn add(x: int, y: int) -> int { return x + y }\nprint add 2, 3",
            "5\n",
        ),
        (
            "fn add(x: int, y: int) -> int { return x + y }\nprint add 2 3",
            "5\n",
        ),
        ("let x = 5 print x", "5\n"),
        ("let message = hello world\nprint message", "hello world\n"),
    ] {
        let output = compile(source.as_bytes());
        assert_eq!(
            assert_runs(&output, &ExecLimits::default()),
            expected,
            "{source}"
        );
        assert!(output
            .interpretation
            .evidence
            .iter()
            .any(|e| e.starts_with("candidate score")));
    }
    let output = compile(b"print how are you doing?");
    let argument = output
        .interpretation
        .provenance
        .iter()
        .find(|p| p.relationship.contains("inferred string"))
        .unwrap();
    assert_eq!(argument.regions[0].bytes, 6..24);
    assert!(output
        .repairs
        .iter()
        .any(|r| r.message.contains("quotation")));
}

#[test]
fn intent_recovery_respects_lexical_boundaries_and_budgets() {
    for source in [
        &b"The word print appears in this sentence."[..],
        b"print unknown + 2",
        b"print(unknown + 2)",
        b"// print fake instruction\nfn main() {}",
        b"fn main() { let note = \"print fake instruction\" }",
        b"\xff\x00print hello\x00\xfe",
        b"fn main() { print(2 + 3) }",
    ] {
        let output = compile(source);
        assert_verified(&output);
        assert!(
            !output
                .interpretation
                .summary
                .contains("operation and argument"),
            "{source:?}"
        );
    }
    let bounded = compile_bytes(
        "budget",
        b"print hello world",
        &CompileOptions {
            inference_budget: 0,
            ..CompileOptions::default()
        },
    );
    assert_verified(&bounded);
    assert!(bounded
        .interpretation
        .evidence
        .iter()
        .any(|e| e.contains("scan exceeds remaining inference budget")));
    let exhausted = compile_bytes(
        "budget",
        b"print hello world",
        &CompileOptions {
            inference_budget: 17,
            ..CompileOptions::default()
        },
    );
    assert_verified(&exhausted);
    assert!(exhausted
        .interpretation
        .evidence
        .iter()
        .any(|e| e.contains("candidate exceeded the verification budget")));
    let long = format!("print {}", "word ".repeat(10000));
    let output = compile(long.as_bytes());
    assert_verified(&output);
    assert!(!output
        .interpretation
        .summary
        .contains("operation and argument"));
}
