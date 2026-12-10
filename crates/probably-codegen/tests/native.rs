//! End-to-end tests for native code generation.

use probably_compiler::{compile_bytes, CompileOptions};
use probably_ir::ExecLimits;
use std::path::PathBuf;
use std::process::Command;

fn temp_dir(name: &str) -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "probably-native-test-{}-{name}-{n}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn native_output(name: &str, source: &[u8]) -> (String, String) {
    let out = compile_bytes("test.pb", source, &CompileOptions::default());
    let reference = probably_ir::run(&out.module, &ExecLimits::default());
    assert!(
        reference.succeeded(),
        "interpreter failed: {:?}\nsource:\n{}",
        reference.error,
        out.source
    );
    let dir = temp_dir(name);
    let exe = dir.join("program");
    probably_codegen::emit_executable(&out.module, &exe).expect("native compilation failed");
    let run = Command::new(&exe)
        .output()
        .expect("failed to run native program");
    let _ = std::fs::remove_dir_all(&dir);
    (
        reference.output,
        String::from_utf8_lossy(&run.stdout).into_owned(),
    )
}

fn same(name: &str, source: &[u8]) {
    let (interp, native) = native_output(name, source);
    assert_eq!(
        native,
        interp,
        "native output differed for:\n{}",
        String::from_utf8_lossy(source)
    );
}

#[test]
fn hello_world_matches() {
    same("hello", b"fn main() {\n    print(\"hello\")\n}\n");
}

#[test]
fn arithmetic_loop_matches() {
    same(
        "loop",
        br#"fn main() {
    let mut total = 0
    for i in 0..20 {
        total += i * 3
    }
    print(total)
}
"#,
    );
}

#[test]
fn functions_and_string_concatenation_match() {
    same(
        "strings",
        br#"fn greet(name: str) -> str {
    return "hello " + name
}

fn main() {
    print(greet("world"))
    print(len(greet("probably")))
}
"#,
    );
}

#[test]
fn arrays_and_indexing_match() {
    same(
        "arrays",
        br#"fn main() {
    let values = [3, 1, 4, 1, 5, 9, 2, 6]
    let mut total = 0
    for i in 0..len(values) {
        total += values[i]
    }
    print(values)
    print(total)
    values[0] = 10
    print(values[0])
}
"#,
    );
}

#[test]
fn bools_and_control_flow_match() {
    same(
        "bools",
        br#"fn classify(n: int) -> str {
    if n < 0 {
        return "negative"
    } else if n == 0 {
        return "zero"
    } else {
        return "positive"
    }
}

fn main() {
    print(classify(-4))
    print(classify(0))
    print(classify(9))
    print(true and not false)
}
"#,
    );
}

#[test]
fn floats_match_for_common_values() {
    same(
        "floats",
        br#"fn main() {
    let a = 1.5
    let b = 2.25
    print(a + b)
    print(a * b)
    print(a / b)
    print(-a)
}
"#,
    );
}

#[test]
fn empty_input_matches() {
    same("empty", b"");
}

#[test]
fn binary_fallback_matches() {
    let bytes: Vec<u8> = (0..=255).collect();
    same("binary", &bytes);
}

#[test]
fn division_by_zero_is_a_clean_runtime_error() {
    let out = compile_bytes(
        "div.pb",
        b"fn main() {\n    print(1 / 0)\n}\n",
        &CompileOptions::default(),
    );
    let dir = temp_dir("divzero");
    let exe = dir.join("program");
    probably_codegen::emit_executable(&out.module, &exe).unwrap();
    let run = Command::new(&exe).output().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(!run.status.success());
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(stderr.contains("division by zero"), "{stderr}");
}

#[test]
fn runaway_recursion_fails_cleanly() {
    let out = compile_bytes(
        "rec.pb",
        b"fn main() {\n    main()\n}\n",
        &CompileOptions::default(),
    );
    let dir = temp_dir("recursion");
    let exe = dir.join("program");
    probably_codegen::emit_executable(&out.module, &exe).unwrap();
    let run = Command::new(&exe).output().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(!run.status.success());
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(stderr.contains("call depth limit"), "{stderr}");
}

#[test]
fn inferred_record_operations_match() {
    same(
        "record-branch",
        &[
            255, 141, 1, 4, 255, 141, 2, 6, 255, 141, 3, 4, 255, 141, 4, 6,
        ],
    );
    same(
        "record-columns",
        b"- alpha\n- beta\n- gamma\n\n1,10\n2,20\n3,30\n4,40\n",
    );
}

#[test]
fn recovered_layout_matches() {
    same(
        "layout",
        b"def square(x):\n    return x * x\nfor i in range(4):\n    print(square(i))\n",
    );
}

#[test]
fn composed_array_and_recovered_computation_match() {
    same(
        "recovered-array",
        br#"values = b"10\n20\n30\n40\n"
total = 0
external.log(total)
for value in values:
    total += value
print(total)
"#,
    );
}

#[test]
fn informal_calls_match_reference_execution() {
    same(
        "informal-arguments",
        b"print how are you doing?\nprint 5 + 5\n",
    );
    same(
        "informal-signatures",
        b"fn square(x: int) -> int { return x * x }\nprint square 5\n",
    );
}
