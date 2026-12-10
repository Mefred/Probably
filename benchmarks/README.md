# Single-file interpretation evaluation

The corpus generator and runner use Python's standard library. Run from the
repository root with the baseline commit present locally.

```sh
baseline=$(mktemp -d)
git archive 807b077 | tar -x -C "$baseline"
cargo build --offline --manifest-path "$baseline/Cargo.toml"
cargo build --offline
python3 benchmarks/single_file.py "$baseline/target/debug/probably" target/debug/probably \
    --readme "$baseline/README.md" > /tmp/probably-single-file.json
```

[Raw results](single_file_results.json) include seven wall-clock measurements
per case and level, throughput, the size of emitted IR text, budget use,
interpreter candidate counts, selected explanations and reconstructed programs.
Wall time includes process startup and IR and explanation printing. These are
debug builds on x86-64 with Rust 1.99.0. Peak memory was outside this run.

## Results

All 18 inputs, including the five locality variants, produced IR and completed
bounded reference execution at all four levels in both builds. All repeated IR
and explanation comparisons matched. The canonical, damaged, and alternate
syntax fixtures each produced the expected `42` at every level.

At I2, 13 base inputs had 10 distinct normalized IR shapes before and 11 after.
Normalization discards printed names, comments and scalar literal values.
Instruction structure can still differ for incidental reasons, so the count
is a diversity proxy alongside fixture-specific recovery checks.

| I2 input | Baseline ms | Updated ms | Functions before → after | Attributed bytes after |
| --- | ---: | ---: | ---: | ---: |
| Original README | 8.16 | 11.02 | 1 → 10 | 1,396 of 14,193 |
| Numeric records | 1.26 | 2.25 | 1 → 3 | 16 of 20 |
| Fixed-width binary records | 1.72 | 1.79 | 1 → 3 | 16 of 16 |
| Mixed regions | 1.74 | 2.75 | 1 → 6 | 57 of 87 |
| Pseudorandom bytes | 4.18 | 3.61 | 1 → 1 | — |
| Repetitive bytes | 7.92 | 8.93 | 1 → 1 | — |

Attributed bytes are the union of the original ranges named in the selected
candidate. They include both parsed bodies and entire evidence-bearing records.
This metric does not separate the bytes consumed as literal values from those
used indirectly to establish a layout. Legacy fallback results report textual
evidence and do not emit equivalent byte ranges.

On the original README, I0 chose statistics, I1 chose one record group, I2
chose four groups and the embedded entry body, and I3 chose eight groups and
the embedded body after four interpreter probes. The metered budget usage
was 0, 4,108, 15,290, and 15,332 respectively.

The mixed fixture retained its normalized IR under a substitution, insertion,
deletion and unrelated-region edit. Changing one numeric field broke an
affine relationship and changed that field's lowering to an indexed array.
The regression tests independently compare each unaffected region's evidence
and original byte slices, including shifted offsets.

## Reconstructed programs

The baseline README `main` printed `probably: text`, 14,193 bytes, 318 lines,
2,027 words, character and control-byte counts, and the sum and maximum of a
64-byte sample. The updated I2 reconstruction includes this fragment.

```probably
fn row_0(field: str) {
    print("- " + field)
}

fn region_0() {
    let fields = ["Probably source code.", "Incorrect Probably source code.", "Photographs.", "Executables.", "Your homework.", "Nothing.", "Whatever is in your Downloads folder."]
    for index in 0..7 {
        row_0(fields[index])
    }
}

fn embedded_0() {
    print("hello, probably")
}
```

Seven prefixed records at byte ranges from `350..373` through `466..505`
justify the loop and its parameter. The parsed body at `1726..1769`
contributes a separate operation. The mixed candidate scored 114, the
records-only candidate 106, and text statistics 50.

For the numeric records, the loop calls
`row_0(1 + index * (1), 10 + index * (10))`. Both affine expressions are
checked against all four rows. The binary record handler prints two invariant
fields, reconstructs a third with an affine expression, and dispatches the
last between 4 and 6 based on the parity of the record index. Reconstructed
sources and exact explanations for these inputs are included in the raw
results.

## Phase 3 comparison

[Phase 3 raw results](phase3_results.json) use the Phase 2 working tree as the
baseline. To reproduce, save its debug binary, README, and benchmark script,
then build the updated tree and run the same harness. The two source snapshots
keep the inputs identical while comparing compiler builds.

```sh
cargo build --offline
python3 benchmarks/single_file.py /tmp/probably-phase2 target/debug/probably \
    --readme /tmp/probably-phase2-readme --script /tmp/probably-phase2-script.py \
    --repeat 7 > /tmp/probably-phase3.json
```

All 27 inputs ran at all four levels in both builds. All 216 runs produced a
successful bounded execution and deterministic repeated IR and explanations.
All 12 measured I2 source round trips matched output and exit status in both
builds. The I2 normalized-shape count across the expanded corpus went from 21
to 19. Multiple degraded layouts now select the same statistical fallback.

| I2 input | Phase 2 ms | Phase 3 ms | Selected interpretation |
| --- | ---: | ---: | --- |
| README | 9.88 | 9.57 | Composed records and embedded entry |
| Phase 2 benchmark script | 5.04 | 4.12 | Affine and periodic operations derived from two literals |
| Indentation | 1.81 | 1.84 | Recovered function and range loop, prints 0, 1, 4, 9 |
| External calls | 1.76 | 1.99 | Statistical fallback with retained layout evidence |
| Numeric records | 1.94 | 1.82 | Affine record loop |
| Fixed-width binary records | 2.21 | 1.94 | Record loop and parity branch |
| Pseudorandom bytes | 4.48 | 3.31 | Binary fallback |

The original benchmark script had three empty declarations in Phase 2's
reconstructed source. Phase 3 records six body statements for `normalize`,
one for `run`, and seventeen for `measure`, including logical statements
formed from multiple physical lines. The report counts 51 layout statements,
42 unsupported statements, 27 unresolved call sites, and 93 literals. All
51 layout statements are withheld from the executable projection. The
selected record program has zero ordinary repair operations. The original
layout losses are reported separately.

For example, the recovery view retains this statement under `run`.

```python
return subprocess.run([str(binary.resolve()), "-", f"-I{level}", *flags],
                      input=data, capture_output=True, check=True)
```

The external call, varying arguments and interpolation remain unresolved.
The raw results contain the complete recovered view, selected reconstructed
source, IR, and explanations. The selected executable iterates the four
numeric rows in the byte literal and the four fixed-width binary records in
the integer array. A regression test also compiles the current benchmark
script directly from the repository.

## Phase 4 comparison

[Phase 4 raw results](phase4_results.json) compare against `bc3dfa2` with
the README and current benchmark input frozen at that commit. The original
Phase 2 script is a separate [fixture](fixtures/phase2_single_file.py).

```sh
baseline=$(mktemp -d)
git archive bc3dfa2 | tar -x -C "$baseline"
cargo build --offline --manifest-path "$baseline/Cargo.toml"
cargo build --offline
python3 benchmarks/single_file.py "$baseline/target/debug/probably" target/debug/probably \
    --readme "$baseline/README.md" --script "$baseline/benchmarks/single_file.py" \
    > /tmp/probably-phase4.json
```

Both builds completed bounded execution and matched repeated IR and explanations
for 34 inputs at all four levels, for 272 total cases. Nineteen tested I2 source
round trips matched output and exit status in each build. Normalized I2 IR
shapes increased from 22 to 23.

The partially supported function previously selected text statistics. It now
keeps `doubled = x * 2` and `return doubled + 1`, records the unresolved
logging effect, and prints `21`. The typed projection also uses the recovered
entry's call argument types. A regression fixture infers a float argument and
returns `2.5` when the emitted source is recompiled at I0 with no inference budget.

The bound array fixture previously ran a record printer. Its loop called
`row_0(10 + index * (10))` and printed each reconstructed value independently.
The new program includes:

```probably
fn __probably_array_0() -> [int] {
    let mut values = [0, 0, 0, 0]
    for index in 0..4 {
        values[index] = (10) + index * (10)
    }
    return values
}
```

The recovered entry assigns the return value to `values`, then uses its
original `total += value` loop to print `100`. The emitted IR contains a call
returning `[int]`, indexed stores in the producer, and indexed loads and
addition in the consumer. The candidate records five projected statements,
a withheld call with unresolved effects, and the source ranges of the literal
and consuming loop. It scores 107 against 85 for the literal-printer
interpretation. Editing the omitted call leaves the reconstructed source and
IR equal. Shifting the progression by ten changes the output to `140` and
preserves the reconstructed consumer.

Both frozen Python scripts still select structural programs for their numeric
and binary literals. The original script retains 51 recovered statements and
the later script retains 61. Both project zero layout statements. Neither
offers an executable entry through the remaining supported operations after
pruning. The bracketed binary data remains recoverable even when a larger
dictionary contains other literal expressions.

The following values are median milliseconds from seven debug CLI runs at I2.
They include process startup and inspection output. Peak memory was outside
this run.

| Input | Baseline ms | Updated ms |
| --- | ---: | ---: |
| README | 10.16 | 9.91 |
| Original Python benchmark | 4.27 | 4.55 |
| Current benchmark snapshot | 5.02 | 5.70 |
| Indentation | 1.84 | 2.15 |
| Independent call | 1.97 | 2.19 |
| Dependent call | 1.87 | 2.13 |
| Partial function | 1.86 | 1.82 |
| Bound array | 2.10 | 2.68 |
| Numeric records | 2.08 | 2.18 |
| Binary records | 2.14 | 2.21 |
| Repetitive bytes | 8.46 | 8.01 |
| Random bytes | 4.51 | 4.35 |
