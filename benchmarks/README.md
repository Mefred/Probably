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

## Phase 5 comparison

[Phase 5 raw results](phase5_results.json) compare against `fa7febd`.
The suite keeps the broader corpus and adds fourteen positive and three
negative intent fixtures. The eight initial examples have source, typed IR,
explanations and runtime output recorded at all four levels.

```sh
baseline=$(mktemp -d)
git archive fa7febd | tar -x -C "$baseline"
cargo build --offline --manifest-path "$baseline/Cargo.toml"
cargo build --offline
python3 benchmarks/single_file.py "$baseline/target/debug/probably" target/debug/probably \
    --readme "$baseline/README.md" --script "$baseline/benchmarks/single_file.py" \
    > /tmp/probably-phase5.json
```

| Level | Positive outputs before | Positive outputs after | Negative fixtures selecting intent recovery after |
| --- | ---: | ---: | ---: |
| I0 | 0 of 14 | 10 of 14 | 0 of 3 |
| I1 | 0 of 14 | 11 of 14 | 0 of 3 |
| I2 | 0 of 14 | 14 of 14 | 0 of 3 |
| I3 | 0 of 14 | 14 of 14 | 0 of 3 |

Both versions compiled all 204 cases and produced identical IR and
explanations on repeated runs. In each version, 203 bounded executions
succeeded. The later Python script at I0 already hit a division-by-zero
runtime error in the baseline and continues to do so. All 87 measured source
round trips matched output and exit status per build. The normalized I2 IR
for README, both Python snapshots, fixed-width binary records, and the
composed array fixture matched across versions.

### Primary regression

At every level, `print hello`, `print hello world`,
`print how are you doing?`, and `pritn hello` previously selected text
statistics. The lexer retained the question mark as unknown punctuation.
The parser had no way to turn the bare word sequence into a call, so
semantic repair never received an operation with its argument. In
`print(hello world)`, it inserted a comma and lowering supplied two
zero-valued locals. With a quoted string, a number, or an arithmetic
expression after `print`, it emitted two disconnected statements and
executed no print operation.

The updated I2 compiler gives `print how are you doing?` a verified intent
score of 110 against 50 for text statistics. The argument is taken from
original bytes `6..24`. The recorded repairs cost four in total for two
parentheses and quotation marks. The I2 metered budget falls from 144 to
51 units. The before and after IR below omit file and block metadata.

```text
before
    print "probably: text"
    print "bytes"
    print 24
    ... sampled-byte calculations ...

after
    print "how are you doing?"
    return
```

The emitted source contains `print("how are you doing?")`. Reference and
native executions print `how are you doing?`.

### Timing

Median milliseconds from seven debug CLI runs at I2 include process startup
and inspection output. Peak memory was outside this run.

| Input | Baseline ms | Updated ms |
| --- | ---: | ---: |
| Primary regression | 1.83 | 1.72 |
| Bare arithmetic | 1.59 | 1.65 |
| User-defined string call | 1.72 | 1.87 |
| Canonical program | 1.49 | 1.48 |
| README | 10.31 | 10.50 |
| Current Python benchmark snapshot | 6.03 | 5.45 |
| Random bytes | 3.96 | 3.51 |
