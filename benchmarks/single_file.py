"""Reproduce the single-file comparison using two locally built compiler binaries."""
import argparse
import hashlib
import json
from pathlib import Path
import random
import re
import statistics
import subprocess
import time

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("before", type=Path)
parser.add_argument("after", type=Path)
parser.add_argument("--readme", type=Path, default=Path("README.md"))
parser.add_argument("--script", type=Path, default=Path(__file__))
parser.add_argument("--original-script", type=Path, default=Path(__file__).with_name("fixtures") / "phase2_single_file.py")
parser.add_argument("--repeat", type=int, default=7)
args = parser.parse_args()

rng = random.Random(42)
numeric = b"1,10\n2,20\n3,30\n4,40\n"
mixed = b"- zero\n- one\n- two\n\n~ context ~\n\n" + numeric + b"\n```\nfn main() { print(900) }\n```\n"
fixtures = {
    "canonical": b'fn main() { print(42) }',
    "damaged": b'fn main { print(42)',
    "alternative": b'function main() { print(42); }',
    "empty": b"",
    "plain": b"Things were going approximately according to plan.",
    "readme": args.readme.read_bytes(),
    "numeric": numeric,
    "records": bytes([255, 141, 1, 4, 255, 141, 2, 6, 255, 141, 3, 4, 255, 141, 4, 6]),
    "random": rng.randbytes(8192),
    "png": bytes.fromhex("89504e470d0a1a0a0000000d4948445200000001000000010802000000"),
    "elf_header": bytes.fromhex("7f454c4602010100000000000000000002003e00"),
    "repetitive": b"\xff\x84\x10" * 50000,
    "mixed": mixed,
    "substitution": mixed.replace(b"zero", b"hero"),
    "insertion": mixed.replace(b"zero", b"zeros"),
    "deletion": mixed.replace(b"zero", b"zer"),
    "field_edit": mixed.replace(b"3,30", b"3,31"),
    "unrelated_edit": mixed.replace(b"context", b"contexts"),
    "benchmark_script": args.script.read_bytes(),
    "original_script": args.original_script.read_bytes(),
    "partial_function": b"def calculate(x):\n    doubled = x * 2\n    external.log(doubled)\n    return doubled + 1\nprint(calculate(10))\n",
    "independent_call": b"def double(x):\n    return x * 2\nx = 10\nexternal.log(x)\nprint(double(x))\n",
    "dependent_call": b"def double(x):\n    return x * 2\nx = external.read()\nprint(double(x))\nprint(double(6))\n",
    "bound_array": br'values = b"10\n20\n30\n40\n"' + b"\ntotal = 0\nexternal.log(total)\nfor value in values:\n    total += value\nprint(total)\n",
    "indentation": b"def square(x):\n    return x * x\nfor i in range(4):\n    print(square(i))\n",
    "external": b"def run(data, *flags):\n    result = service.run(flags, input=data)\n    return result\n",
    "raw_literal": br'def greet():' + b"\n" + br'    print(r"\s+")' + b"\ngreet()\n",
    "multiline": b'def say():\n    print("""one\ntwo""")\nsay()\n',
    "lua_like": b"function add(a, b)\n    return a + b\nend\nprint(add(2, 3))\n",
    "c_like": b"int add(int a, int b) { return a + b; }\n",
    "pseudocode": b"for i in [1, 2, 3]:\n    if i > 1 and i < 4:\n        print(i)\n",
    "unsupported_layout": b"def test(source):\n    x, y = source\n    if x in y:\n        return {'x': x}\n",
}

fixtures["bound_array_edit"] = fixtures["bound_array"].replace(br"10\n20\n30\n40", br"20\n30\n40\n50")
fixtures["omission_edit"] = fixtures["bound_array"].replace(b"log(total)", b"log(12345)")
composition_cases = ("partial_function", "independent_call", "dependent_call", "bound_array", "bound_array_edit", "omission_edit")

intent_cases = {
    "intent_word": (b"print hello", "hello\n"),
    "intent_words": (b"print hello world", "hello world\n"),
    "intent_question": (b"print how are you doing?", "how are you doing?\n"),
    "intent_parentheses": (b"print(hello world)", "hello world\n"),
    "intent_quoted": (b'print "hello world"', "hello world\n"),
    "intent_number": (b"print 42", "42\n"),
    "intent_arithmetic": (b"print 5 + 5", "10\n"),
    "intent_typo": (b"pritn hello", "hello\n"),
    "intent_spacing": ("print café\tdu  matin!".encode(), "café\tdu  matin!\n"),
    "intent_sequence": (b"print first message\nprint second message", "first message\nsecond message\n"),
    "intent_binding": (b"let x = 72\nprint x", "72\n"),
    "intent_text_binding": (b"let greeting = good morning\nprint greeting", "good morning\n"),
    "intent_named_call": (b'fn greet(name: str) { print("Hi " + name) }\ngreet Mira', "Hi Mira\n"),
    "intent_nested": (b"fn square(x: int) -> int { return x * x }\nprint square 8", "64\n"),
    "intent_prose": (b"The word print appears in this sentence.", None),
    "intent_unknown_arithmetic": (b"print unknown + 2", None),
    "intent_binary": (b"\xff\x00print hello\x00\xfe", None),
}
for name, (data, expected) in intent_cases.items():
    fixtures[name] = data


def normalize(ir):
    ir = re.sub(r"(?m)^\s*//.*\n", "", ir)
    ir = re.sub(r'"(?:\\.|[^"\\])*"', '"?"', ir)
    ir = re.sub(r"@[A-Za-z_]\w*", "@function", ir)
    ir = re.sub(r"(\(|, )\w+: (?=\[?\w+\]?[,\)])", r"\1", ir)
    ir = re.sub(r"[$A-Za-z_]\w*(?=%\d)", "", ir)
    return re.sub(r"(?<![\w%])-?\d+(?:\.\d+)?(?!\w)", "?", ir)


def run(binary, level, data, *flags, check=True):
    return subprocess.run([str(binary.resolve()), "-", f"-I{level}", *flags],
                          input=data, capture_output=True, check=check)


def measure(binary, level, name, data):
    durations = []
    for _ in range(args.repeat):
        start = time.perf_counter_ns()
        result = run(binary, level, data, "--emit-ir", "--explain")
        durations.append(time.perf_counter_ns() - start)
    repeat = run(binary, level, data, "--emit-ir", "--explain")
    output = run(binary, level, data, "--run", check=False)
    explain = result.stderr.decode()
    spans = set()
    for a, b in re.findall(r"source 0 bytes (\d+)\.\.(\d+)", explain):
        spans.update(range(int(a), int(b)))
    stats = dict(re.findall(r"(?m)^  ([\w ]+): +([^\n]+)$", explain))
    measured = {
        "bytes": len(data),
        "wall_ns": durations,
        "median_ms": statistics.median(durations) / 1e6,
        "throughput_bytes_per_s": len(data) * 1e9 / statistics.median(durations),
        "deterministic": (repeat.stdout, repeat.stderr) == (result.stdout, result.stderr),
        "ir_bytes": len(result.stdout),
        "normalized_ir": hashlib.sha256(normalize(result.stdout.decode()).encode()).hexdigest()[:16],
        "attributed_bytes": len(spans),
        "stats": stats,
        "run_exit": output.returncode,
        "output": output.stdout.decode() if name in ("canonical", "damaged", "alternative", "indentation", "raw_literal", "multiline", *composition_cases) else None,
    }
    if name in intent_cases:
        _, expected = intent_cases[name]
        measured["intent_selected"] = "operation and argument recovery" in stats.get("summary", "")
        measured["expected_output"] = expected
        measured["output"] = output.stdout.decode()
        measured["intent_assertion"] = (measured["output"] == expected) if expected is not None else not measured["intent_selected"]

    if name in intent_cases or level == 2 and name in ("canonical", "damaged", "readme", "numeric", "records", "mixed",
                               "benchmark_script", "original_script", "indentation", "external", "raw_literal", "multiline", "random", *composition_cases):
        source = run(binary, level, data, "--emit-source").stdout
        round_trip = run(binary, level, source, "--run", check=False)
        measured["round_trip_output_equal"] = (output.returncode, output.stdout) == (round_trip.returncode, round_trip.stdout)
        measured["source"] = source.decode()
        measured["explanation"] = explain
        if name in ("benchmark_script", "original_script", "indentation", "external", *composition_cases, *intent_cases):
            measured["ir"] = result.stdout.decode()
            recovery = run(binary, level, data, "--emit-recovered", check=False)
            if recovery.returncode == 0:
                measured["recovered"] = recovery.stdout.decode()
                measured["recovered_body_statements"] = {
                    function: len(re.findall(fr"scope {function}\][ ]{{5,}}\S", measured["recovered"]))
                    for function in ("normalize", "run", "measure")
                }
    return measured


report = {
    "readme_sha256": hashlib.sha256(fixtures["readme"]).hexdigest(),
    "script_sha256": hashlib.sha256(fixtures["benchmark_script"]).hexdigest(),
    "original_script_sha256": hashlib.sha256(fixtures["original_script"]).hexdigest(),
    "runs": {},
}
for version, binary in (("before", args.before), ("after", args.after)):
    report["runs"][version] = {
        str(level): {name: measure(binary, level, name, data) for name, data in fixtures.items()}
        for level in range(4)
    }
print(json.dumps(report, indent=2))
