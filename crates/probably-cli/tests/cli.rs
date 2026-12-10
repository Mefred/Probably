//! Command line interface tests.

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_probably")
}

fn temp_dir(name: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("probably-cli-{}-{name}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn run_stdin(args: &[&str], input: &[u8]) -> std::process::Output {
    let mut child = Command::new(bin())
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn probably");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input)
        .expect("write stdin");
    child.wait_with_output().expect("wait probably")
}

fn stdout(output: &std::process::Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &std::process::Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn help_and_version() {
    let help = Command::new(bin()).arg("--help").output().unwrap();
    assert!(help.status.success());
    let text = stdout(&help);
    assert!(text.contains("USAGE"), "{text}");
    assert!(text.contains("--emit-ir"), "{text}");
    assert!(text.contains("-I3"), "{text}");

    let version = Command::new(bin()).arg("--version").output().unwrap();
    assert!(version.status.success());
    assert!(stdout(&version).contains("probably"));
}

#[test]
fn bad_arguments_use_exit_code_two() {
    let unknown = Command::new(bin()).arg("--nonsense").output().unwrap();
    assert_eq!(unknown.status.code(), Some(2));
    assert!(stderr(&unknown).contains("unknown option"));

    let level = Command::new(bin()).arg("-I9").output().unwrap();
    assert_eq!(level.status.code(), Some(2));

    let budget = Command::new(bin())
        .args(["--inference-budget", "many"])
        .output()
        .unwrap();
    assert_eq!(budget.status.code(), Some(2));
}

#[test]
fn missing_input_is_an_environmental_error() {
    let missing = Command::new(bin())
        .arg("/definitely/not/a/real/probably/input")
        .output()
        .unwrap();
    assert_eq!(missing.status.code(), Some(1));
    assert!(!stderr(&missing).is_empty());
}

#[test]
fn stdin_is_compiled_and_run() {
    let output = run_stdin(&["-", "--run"], b"print(1 + 2)\n");
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(stdout(&output), "3\n");
}

#[test]
fn emit_modes_print_without_writing_an_executable() {
    let dir = temp_dir("emit");
    let source = dir.join("program.pb");
    std::fs::write(&source, b"fn main() {\n    print(\"hi\")\n}\n").unwrap();

    let emitted_source = Command::new(bin())
        .arg(&source)
        .arg("--emit-source")
        .output()
        .unwrap();
    assert!(emitted_source.status.success());
    assert!(stdout(&emitted_source).contains("fn main"));
    assert!(!dir.join("a.out").exists());

    let emitted_ir = Command::new(bin())
        .arg(&source)
        .arg("--emit-ir")
        .output()
        .unwrap();
    assert!(emitted_ir.status.success());
    let ir = stdout(&emitted_ir);
    assert!(ir.contains("module probably"), "{ir}");
    assert!(ir.contains("entry"), "{ir}");

    let explained = Command::new(bin())
        .arg(&source)
        .arg("--explain")
        .output()
        .unwrap();
    assert!(explained.status.success());
    let explain = stderr(&explained);
    assert!(explain.contains("interpretation"), "{explain}");
    assert!(explain.contains("canonical"), "{explain}");
    assert!(explain.contains("statistics"), "{explain}");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn native_executable_matches_interpreted_output() {
    let dir = temp_dir("native");
    let source = dir.join("program.pb");
    std::fs::write(
        &source,
        b"fn main() {\n    let mut total = 0\n    for i in 0..10 { total += i }\n    print(total)\n}\n",
    )
    .unwrap();
    let exe = dir.join("program");

    let interpreted = Command::new(bin())
        .arg(&source)
        .arg("--run")
        .output()
        .unwrap();
    assert!(interpreted.status.success());

    let compiled = Command::new(bin())
        .arg(&source)
        .arg("-o")
        .arg(&exe)
        .output()
        .unwrap();
    assert!(compiled.status.success(), "{}", stderr(&compiled));
    assert!(exe.exists());

    let native = Command::new(&exe).output().unwrap();
    assert!(native.status.success());
    assert_eq!(stdout(&native), stdout(&interpreted));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn inference_levels_are_accepted_and_distinct() {
    let source = b"fn id(x) {\n    return x\n}\nfn main() {\n    print(id(3))\n}\n";
    let mut outputs = Vec::new();
    for level in ["-I0", "-I1", "-I2", "-I3"] {
        let output = run_stdin(&["-", "--run", level], source);
        assert!(output.status.success(), "{level}: {}", stderr(&output));
        outputs.push(stdout(&output));
    }
    assert_eq!(outputs[0], "()\n");
    assert_eq!(outputs[1], "3\n");
    assert_eq!(outputs[2], outputs[1]);
    assert_eq!(outputs[3], outputs[2]);
}

#[test]
fn runtime_errors_use_exit_code_three() {
    let output = run_stdin(&["-", "--run"], b"fn main() {\n    print(1 / 0)\n}\n");
    assert_eq!(output.status.code(), Some(3));
    assert!(stderr(&output).contains("division by zero"));
}

#[test]
fn directories_are_compiled_recursively() {
    let dir = temp_dir("directory");
    std::fs::create_dir_all(dir.join("nested")).unwrap();
    std::fs::write(dir.join("a.pb"), b"fn helper() { print(\"a\") }\n").unwrap();
    std::fs::write(dir.join("nested/b.pb"), b"fn main() { helper() }\n").unwrap();

    let output = Command::new(bin()).arg(&dir).arg("--run").output().unwrap();
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(stdout(&output), "a\n");

    let explained = Command::new(bin())
        .arg(&dir)
        .arg("--explain")
        .output()
        .unwrap();
    assert!(explained.status.success());
    assert!(stderr(&explained).contains("directory"));
    assert!(stderr(&explained).contains("nested/b.pb"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn emit_ir_is_deterministic() {
    let source = b"fn main() {\n    let mut n = 0\n    for i in 0..5 { n += i }\n    print(n)\n}\n";
    let first = run_stdin(&["-", "--emit-ir"], source);
    let second = run_stdin(&["-", "--emit-ir"], source);
    assert!(first.status.success());
    assert!(second.status.success());
    assert_eq!(stdout(&first), stdout(&second));
}
