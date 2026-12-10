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
    "indentation": b"def square(x):\n    return x * x\nfor i in range(4):\n    print(square(i))\n",
    "external": b"def run(data, *flags):\n    result = service.run(flags, input=data)\n    return result\n",
    "raw_literal": br'def greet():' + b"\n" + br'    print(r"\s+")' + b"\ngreet()\n",
    "multiline": b'def say():\n    print("""one\ntwo""")\nsay()\n',
    "lua_like": b"function add(a, b)\n    return a + b\nend\nprint(add(2, 3))\n",
    "c_like": b"int add(int a, int b) { return a + b; }\n",
    "pseudocode": b"for i in [1, 2, 3]:\n    if i > 1 and i < 4:\n        print(i)\n",
    "unsupported_layout": b"def test(source):\n    x, y = source\n    if x in y:\n        return {'x': x}\n",
}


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
        "output": output.stdout.decode() if name in ("canonical", "damaged", "alternative", "indentation", "raw_literal", "multiline") else None,
    }
    if level == 2 and name in ("canonical", "damaged", "readme", "numeric", "records", "mixed",
                               "benchmark_script", "indentation", "external", "raw_literal", "multiline", "random"):
        source = run(binary, level, data, "--emit-source").stdout
        round_trip = run(binary, level, source, "--run", check=False)
        measured["round_trip_output_equal"] = (output.returncode, output.stdout) == (round_trip.returncode, round_trip.stdout)
        measured["source"] = source.decode()
        measured["explanation"] = explain
        if name in ("benchmark_script", "indentation", "external"):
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
    "runs": {},
}
for version, binary in (("before", args.before), ("after", args.after)):
    report["runs"][version] = {
        str(level): {name: measure(binary, level, name, data) for name, data in fixtures.items()}
        for level in range(4)
    }
print(json.dumps(report, indent=2))
