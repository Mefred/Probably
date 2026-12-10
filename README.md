# Probably

> I mean... It's Probably source code.

Probably is a general-purpose programming language that automatically fixes code for compilation.

Unfortunately, the compiler has a known bug where it thinks everything is source code.

We have decided not to fix this.

## Source code

Probably supports a wide variety of source code, including:

- Probably source code.
- Incorrect Probably source code.
- Photographs.
- Executables.
- Your homework.
- Nothing.
- Whatever is in your Downloads folder.

Every finite byte sequence is valid Probably source code. Whether it is particularly good source code is a separate question.

```sh
probably hello.pb
probably cat.png
probably steam.exe
probably homework.pdf
probably ~/Downloads/
```

The compiler will attempt to determine what you meant. It is entirely possible that you meant nothing at all. That is not a compilation error.

## Is this a real compiler?

Probably.

It is written in Rust and implements a byte-native frontend, costed repair and inference, a strict typed intermediate representation, a verifier, a bounded reference interpreter, and native code generation through Cranelift.

There is no LLM, network service, or catalogue of randomly selected programs involved. The compiler has to misunderstand your files on its own.

Canonical syntax is Rust-shaped, with optional type annotations and semicolons. The implemented language surface is currently small. The accepted source surface is considerably larger.

## Quick start

```sh
cargo build --release
./target/release/probably examples/hello.pb --run
./target/release/probably examples/hello.pb          # writes ./a.out
./target/release/probably examples/hello.pb -o hello
./hello
```

```probably
fn main() {
    print("hello, probably")
}
```

```console
$ probably hello.pb --run
hello, probably
```

The native executable produced by the default mode has the same observable output as the interpreter across the tested language surface.

## What did I just compile?

Probably distinguishes three kinds of source code, all of which are source code:

1. **Definitely source code** is parsed normally and bypasses speculative reinterpretation.
2. **Probably source code** is parsed with costed repairs: missing delimiters, misspelled keywords, missing operators, undefined names, wrong argument counts, missing returns, contradictory declarations, alternate conventions, and invalid bytes.
3. **Source code of questionable origin** is interpreted structurally. Recognized container headers (PNG, GIF, JPEG, PDF, ZIP, ELF, BMP, WAV, MP3), integer progressions, repeated units, text statistics, and a general byte-sample fallback all become small canonical programs whose behaviour is derived from the actual input bytes.

The compiler never executes input bytes, never treats bytes as machine code, and never invents an answer from a hash. Structural inference can turn recurring records into loops, parameters, arithmetic, and branches. When the evidence is sparse, Probably can still provide a respectable set of byte statistics.

```console
$ probably holiday-photo.png --explain --run
probably: interpretation
  kind:        header-structural
  confidence:  96%
  summary:     recognized png container; derived dimensions and byte statistics
  evidence:
    - recognized `png` container signature
    - input length 24311 bytes
    - declared width 1920
    - declared height 1080
...
```

## For those who insist on writing source code

```probably
fn sum(values: [int]) -> int {
    let mut total = 0
    for i in 0..len(values) {
        total += values[i]
    }
    return total
}

fn main() {
    let values = [1, 2, 3, 4, 5]
    print("total:")
    print(sum(values))
}
```

```console
$ probably sum.pb --run
total:
15
```

Semicolons and many type annotations are optional. Untyped parameters and returns are inferred at the default inference level.

```probably
fn id(x) {
    return x
}

fn main() {
    print(id(3))
}
```

```console
$ probably id.pb --run
3
$ probably id.pb --run -I0
()
```

You can configure how hard the compiler tries to understand you. Higher inference levels may change the meaning of ambiguous input, not merely its performance.

| Flag | Behaviour |
| --- | --- |
| `-I0` | Minimal delimiter and keyword recovery. No signature inference; untyped parameters and returns default to `int`/unit. |
| `-I1` | Intraprocedural inference, plus inexpensive analysis of one structural region. |
| `-I2` | Whole-program fixed-point inference across call sites, plus composition of several regions within one file (default). |
| `-I3` | `-I2` plus wider structural search and bounded execution-based candidate ranking. |

## Asking Probably to do things

```text
probably [OPTIONS] [INPUT]
```

`INPUT` may be a file, a directory, or `-` for stdin. With no input and piped stdin, standard input is read. Directories are walked deterministically and recursively.

| Option | Meaning |
| --- | --- |
| `-o, --output PATH` | Write the native executable to `PATH`. |
| `--emit-source` | Print reconstructed source for the selected interpretation. |
| `--emit-recovered` | Show layout scopes and unresolved operations when available. |
| `--emit-ir` | Print the stable textual IR. |
| `--explain` | Print interpretation, evidence, units and statistics to stderr. |
| `--run` | Interpret the verified module and print its output. |
| `--inference-budget N` | Bound inference work (default `100000`). |
| `-I0` … `-I3` | Select the inference level. |
| `-h, --help` | Show help. |
| `-V, --version` | Show the version. |

By default a native executable is written to `a.out`. If any inspection mode (`--emit-source`, `--emit-recovered`, `--emit-ir`, `--explain`, `--run`) is selected, no executable is written unless `-o` is also supplied.

Exit codes:

| Code | Meaning |
| --- | --- |
| `0` | Success. |
| `1` | Environmental error (unreadable path, empty directory, linking failure). |
| `2` | Command-line usage error. |
| `3` | A bounded runtime error occurred under `--run`. |

`CC` may be set to choose the C compiler used to link native executables.

## What did it think I meant?

```console
$ probably hello.pb --emit-ir
module probably {
  // provenance: hello.pb
  entry @main

  // file: hello.pb
  fn @main() {
    block b0:
      print "hello, probably"
      return
  }
}
```

`--emit-source` prints the selected interpretation’s reconstructed program, including synthesized functions. Verified layout projections and structural candidates produce reparsable Probably source. Legacy repairs can still defer semantic changes to lowering. `--emit-ir` displays the executable interpretation. `--emit-recovered` shows the original layout statements when unsupported operations lead the compiler to choose a different interpretation.

With compositional inference, an unsupported standalone call can be left out
while a surrounding calculation survives. The recovery view records the
omitted effect. A numerical byte literal can also supply a recovered loop
when its declaration and the loop identify the same input. Probably now has
some evidence that the numbers were going somewhere.

A known operation can also help the compiler recover its own arguments.
`print how are you doing?` becomes a call with an inferred string.
`print 5 + 5` keeps the addition. A declared parameter such as `name: str`
can provide the same evidence for a user-defined operation.

## How this is somehow implemented

```text
bytes
  │
  ├─ byte-native lexer ──► tokens + unknown-byte spans
  │
  ├─ error-tolerant parser ──► AST + repair log
  │
  ├─ structural analyser ──► candidate programs + evidence
  │
  ├─ interpretation choice ──► canonical / repaired / structural / directory
  │
  ├─ identifier + signature inference ──► typed declarations
  │
  ├─ AST → IR lowering ──► explicit types, blocks, locals, terminators
  │
  ├─ verifier ──► valid symbol references, definite assignment, return types
  │
  ├─ bounded interpreter (reference semantics)
  │
  └─ Cranelift object + embedded C runtime + system linker ──► native executable
```

The interpreter is the reference semantics. Native code generation consumes the same verified IR and never sees source bytes as executable content.

### Workspace

| Crate | Responsibility |
| --- | --- |
| `probably-syntax` | Source discovery, byte-native lexer, AST, parser, repairs, pretty-printer. |
| `probably-ir` | Typed IR, textual printer, verifier, bounded interpreter and runtime limits. |
| `probably-compiler` | Interpretation selection, structural analysis, repair, signature inference, lowering, directory combination, compilation pipeline. |
| `probably-codegen` | Cranelift native backend, embedded C runtime, linking, object/executable emission. |
| `probably-cli` | The `probably` command. |

The workspace intentionally avoids a crate per concept. The syntax, IR, compiler, codegen and CLI boundaries correspond to real data and dependency boundaries.

## Predictably questionable decisions

- Given identical inputs, options and environment, compilation is deterministic: the reconstructed source, IR text, repair log, unit ordering and executable semantics are stable.
- Inference is bounded by an explicit budget. Exhausting it never fails compilation; it limits how much repair or candidate ranking is attempted.
- Directory discovery sorts entries lexically, does not follow symbolic links, skips special files, and enforces file, per-file byte and total-byte limits.
- IR is verified before interpretation or code generation. The verifier checks explicit types, valid function/local/block references, assignment, returns and entry-point shape.
- Compile-time candidate probes and `--run` use step, output, call-depth and array-length limits.
- The native runtime is trusted build input embedded in the compiler. User bytes do not contribute machine code, shell commands, file paths, network operations or process capabilities.
- There is no ownership system, no unsafe language feature, and no inferred capability to touch the outside world beyond printing and the compiler's own file I/O.

## Making sure things still compile

```sh
cargo test --workspace
cargo clippy --workspace --all-targets
cargo fmt --all -- --check
```

The test suites cover canonical programs, malformed sources, keyword and identifier typos, missing delimiters, invalid UTF-8, empty input, every single byte value, deterministic pseudo-random binaries, repeated and periodic data, common container headers, directory discovery and symlink handling, determinism, IR verification, native/interpreter differential behaviour, CLI exit codes and error paths, runtime bounds, and the guarantee that input files are never executed.

Native tests require a working C compiler. Without one, those tests fail at link time with an explicit error; the interpreter and the remaining suites stay testable.

## Things Probably can probably do

Implemented:

- Byte-native source handling and total compilation for arbitrary bytes.
- Canonical syntax: functions, `let`/`let mut`, optional types and semicolons, `if`/`else`, `while`, `for` over ranges and arrays, arrays, indexing, assignment, strings, comments, numeric and boolean expressions.
- Types: `int` (64-bit), `float` (IEEE-754 binary64), `bool`, `str`, `byte`, `i8`–`i64`, `u8`–`u64`, `f32`, `f64`, unit, and one-level arrays.
- Costed repairs for typos, missing delimiters/operators/parameters, undefined symbols, wrong argument counts, incompatible types, missing returns, duplicate/contradictory declarations and alternate conventions.
- Four genuinely distinct inference levels, bounded by a deterministic budget.
- Verified basic-block IR with a stable textual form and provenance.
- Reference interpreter with resource limits.
- Cranelift native code generation with an embedded C runtime and interpreter/native differential tests.
- Deterministic recursive directory compilation with cross-file function resolution and a synthesized entry point.
- CLI inspection and execution modes.

Things Probably cannot do yet (despite accepting their source code):

- `struct` and `impl` declarations parse and round-trip, but field and method semantics are not lowered. Field access is a repaired default. Methods are not callable.
- Arrays are one level deep. Nested array types are repaired to a one-level array.
- Strings are byte sequences at the lexer, but IR strings are UTF-8 `String` values; invalid UTF-8 and embedded NULs inside string literals are lossily represented. Native strings are NUL-terminated.
- String indexing is not implemented and is repaired to a zero byte. Numeric-to-string conversion (`str(x)`) is not implemented except for identity.
- No closures, generics, traits, modules/imports, exceptions, pattern matching, or ownership/lifetime features.
- No standard input, environment, file, network, process or foreign-function APIs in the language.
- No incremental compilation, package manager, debugger, or source maps.
- The native backend links with the system C compiler; a C compiler is therefore required to produce executables.
- The verifier, interpreter and native backend are implemented but not formally proved. They are tested and explicitly bounded.

See the [single-file evaluation](benchmarks/README.md) for measured results and reconstructed examples.

See [docs/LANGUAGE.md](docs/LANGUAGE.md) for the language guide, [docs/SPEC.md](docs/SPEC.md) for the technical specification, and [docs/STANDARD.md](docs/STANDARD.md) for the short normative standard.

## Known bugs

The compiler thinks everything is source code.

If a readable file fails to compile because of its contents, please open an issue. Environmental failures and configured resource limits are separate matters.

An issue titled `steam.exe does not compile` is entirely reasonable here. Please provide a small, legally shareable reproduction rather than uploading proprietary executables.

If a photograph compiles into a disappointing program, that is also useful feedback. Include the reconstructed source and interpretation evidence where possible.

## Frequently questioned decisions

**What is the file extension?** `.pb` is the convention. The compiler is not particularly concerned about it.

**Can I compile this README?** Yes, subject to the same resource and environmental limits as any other input. Its interpretation is not necessarily a documentation viewer.

**Does compiling an executable run the original executable?** No. Input bytes are interpreted as source, never executed directly.

**Does Probably know what I meant?** Probably not. It makes a deterministic, evidence-based attempt.

**Is this useful?** That is currently being investigated.

## Things we probably shouldn't implement

These are future research goals, not implemented tools:

- **Probably Not:** an inverse compiler that attempts to represent a program as ordinary files, such as images or documents.
- **Could Be:** a tool that attempts to modify an existing file as little as possible so it compiles into a specified program.
- **Self-hosting:** eventually compiling Probably from a repository containing an unreasonable number of photographs and other files.
- More interesting structural inference, speculative linking, incremental compilation, and faster compilation of large inputs.

## License

MIT OR Apache-2.0.
