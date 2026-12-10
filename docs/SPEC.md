# Probably technical specification

This document describes the implemented architecture and internal contracts. It is a specification of the version in this repository, not a promise about future versions. For the user-facing language, see [LANGUAGE.md](LANGUAGE.md); for the short normative standard, see [STANDARD.md](STANDARD.md).

## 1. Design goals

1. **Totality over source bytes.** `compile_bytes` returns a verified module for every finite byte sequence. It does not return an error because of source contents.
2. **Determinism.** Identical source bytes, options and environment produce identical reconstructed source, IR, repair ordering and observable behaviour. There is no randomness, time dependence, network access or LLM involvement.
3. **Bounded inference.** Every search is metered by an explicit work budget. Budget exhaustion changes the chosen interpretation but is never a compilation failure.
4. **Canonical syntax is privileged.** A valid program with zero parser repairs bypasses speculative reinterpretation at every inference level.
5. **Verified execution.** Interpretation and native code generation consume only IR that passes the verifier.
6. **No source execution.** Source bytes are data. They are never executed, mapped as code, interpreted as shell commands, or used to infer filesystem, network or process capabilities.
7. **Real interpretations.** Structural fallbacks use actual input bytes in computation. They do not emit empty programs, embed unused input, hash input into arbitrary programs, or select from a fixed catalogue.
8. **Small, honest architecture.** Five crates separate the frontend, IR, compiler, native backend and CLI. The interpreter lives with the IR because the verifier and reference semantics are coupled.

## 2. Workspace

```text
probably/
  Cargo.toml
  crates/
    probably-syntax/   byte-native source, lexer, AST, parser, pretty printer
    probably-ir/       typed IR, textual printer, verifier, interpreter
    probably-compiler/ interpretation, repair, inference, lowering, pipeline
    probably-codegen/  Cranelift backend, embedded C runtime, linking
    probably-cli/      `probably` executable
  docs/
  examples/
```

Dependency direction:

```text
probably-cli
  ├─ probably-compiler
  │    ├─ probably-syntax
  │    └─ probably-ir
  │         └─ probably-syntax
  ├─ probably-ir
  └─ probably-codegen
       └─ probably-ir
```

`probably-codegen` depends on `probably-ir` for IR definitions and verification. `probably-compiler` does not depend on `probably-codegen`; native emission is a separate consumer of verified IR.

Cranelift crates are pinned to `0.138.1`, with `target-lexicon = "0.13.5"`.

## 3. Source model

### 3.1 Source files

`SourceFile` stores raw bytes, a stable display name, the reported file size, and whether it was truncated. It never requires UTF-8.

`SourceFile::read_limited` reads at most `DiscoveryLimits::max_file_bytes` (default 64 MiB) and records truncation. `text_lossy` exists only for diagnostics and text heuristics.

`probably_text(bytes)` is a deterministic heuristic:

- empty input is text;
- a valid UTF-8 sample is text if control bytes are at most 5% of the sample;
- otherwise a sample is text if at least 85% of bytes are printable ASCII or whitespace.

The sample is capped at 8192 bytes.

### 3.2 Directory discovery

`discover(root, limits)` walks with an explicit stack:

- entries are sorted lexically at each directory;
- the final list is sorted by slash-separated relative path;
- symbolic links are not followed and produce warnings;
- special files are ignored with warnings;
- unreadable entries produce warnings, not failures;
- limits: 4096 files, 64 MiB per file, 256 MiB total by default;
- reaching a limit truncates discovery with a warning.

An empty directory is an environmental error. A directory containing only ignored entries is treated the same way.

Relative paths are sanitized with `sanitize_name` for synthesized identifiers. Sanitization lowercases ASCII alphanumerics and maps everything else to `_`; an empty result becomes `file`.

## 4. Lexing

The lexer consumes every input byte exactly once. Output:

```rust
LexOutput {
    tokens: Vec<Token>,
    repairs: Vec<Repair>,
    unknown_bytes: usize,
}
```

Token kinds include identifiers, integers, floats, byte-string literals, booleans, keywords, operators, delimiters, `Unknown(Vec<u8>)` and EOF.

### 4.1 Lexical rules

- Whitespace: space, tab, carriage return, newline.
- `//` line comments, `/* ... */` nested block comments.
- `#` line comments only at byte offset 0, or when followed by whitespace, `!`, or EOF. This keeps arbitrary binary hashes visible.
- Identifiers: ASCII letter or `_`, then ASCII alphanumerics or `_`.
- Numbers: decimal, `0x`/`0X`, `0b`/`0B`, `0o`/`0O`; underscores ignored; optional fraction and exponent for decimal floats.
- Integer overflow: repaired to `0` with a warning.
- Float parse failure: repaired to `0.0` with a warning.

### 4.2 Strings

Both `"` and `'` introduce string literals. A single-quoted literal is accepted with a repair warning. Unescaped newlines terminate a double-quoted literal. A missing closing quote is repaired.

Escapes:

| Escape | Result |
| --- | --- |
| `\n` | newline |
| `\r` | carriage return |
| `\t` | tab |
| `\0` | NUL |
| `\` | backslash |
| `\"`, `\'` | quote |
| `\xNN` | one byte, if both hex digits are present |
| `\u{...}` | Unicode scalar encoded as UTF-8 |

Invalid escapes retain the escaped character and produce a repair.

### 4.3 Unknown bytes

Unrecognized bytes become `Unknown` tokens and increment `unknown_bytes`. The parser turns unknown runs into empty statements with costed repairs. Structural analysis may still select a non-source interpretation for the same input.

## 5. Parsing and AST

The parser is recursive descent with bounded recovery. It does not require canonical separators or balanced delimiters.

AST highlights:

- `Program { items, span }`
- `Item::{Function, Struct, Impl}`
- `FunctionDecl { name, params, ret, body, file, synthesized }`
- `TypeExpr::{Named, Array}`
- `Stmt::{Let, Expr, Return, If, For, While, Break, Continue, Block, Empty}`
- `Expr::{Int, Float, Bool, Str, Unit, Ident, Array, Unary, Binary, Assign, Call, Index, Field, Paren, Range}`

`Block` has statements and an optional tail expression. Semicolons are optional and recorded only for expression statements.

### 5.1 Recovery

Recovery inserts, replaces or removes tokens at plausible boundaries. Every decision is a `Repair` with:

```rust
Repair {
    kind: RepairKind,
    cost: u32,
    message: String,
    span: Span,
    replacement: Option<String>,
}
```

Repair kinds:

```text
InsertDelimiter   ReplaceToken      RemoveToken
CorrectKeyword    CorrectIdentifier InsertExpression
InsertOperator    SynthesizeVariable SynthesizeFunction
InferType         InsertReturn      CoerceType
SynthesizeEntryPoint Structural      IgnoreBytes
Other
```

`SynthesizeFunction` is currently reserved: unknown calls are repaired to default values rather than stubs.

Representative recoveries:

- missing `{`/`}`/`(`/`)`/`[`/`]` inserted at statement, brace or EOF boundaries;
- missing `,` between call arguments or array elements;
- missing `=` in `let x 10`;
- missing `in` in `for x 0..10`;
- missing closing quote at line or file end;
- `else` without `if` discarded;
- unbraced bodies wrapped in a block;
- top-level statements collected into a synthesized `main`;
- misspelled keywords corrected by bounded Damerau-Levenshtein distance;
- `def`/`func`/`function`/`fun` treated as `fn`;
- `:` after a function or loop signature treated as a body opener;
- unknown identifiers left for semantic repair.

Keyword typo repair deliberately rejects identifiers shorter than three characters and identifiers followed by assignment, call, field or index tokens. This prevents canonical short names such as `i`, `n`, or `iff` from being reinterpreted as keywords.

### 5.2 Canonical source reconstruction

`probably_syntax::pretty::pretty_program_with_files` prints canonical source from the final AST. It is used by `--emit-source` and for structural candidate diagnostics. Legacy reconstruction can still contain expressions that require lowering-time repair. Verified layout and structural candidates are checked before selection.

The pretty printer includes synthesized functions and records per-item file provenance as `// file: ...` comments when requested.

## 6. Structural analysis

`probably_compiler::analyze::candidates(bytes)` returns deterministic candidates in priority order. It always returns at least one candidate. The pipeline calls `candidates_limited(bytes, max_structural_bytes)`: header, progression and repetition detection inspect at most the first `max_structural_bytes` bytes (1 MiB by default), while the generated program still samples the full input deterministically.

Legacy candidate types:

| Kind | Trigger | Program behavior |
| --- | --- | --- |
| `Empty` | zero-length input | prints an empty-input message |
| `HeaderStructural` | PNG, GIF, JPEG, PDF, ZIP, ELF, BMP, WAV, MP3 signature | prints size, dimensions where available, header details, and sampled-byte sum/max |
| `ProgressionStructural` | textual integer sequence of at least 4 terms that is arithmetic, quadratic (at least 5 terms) or geometric | loop that prints the terms |
| `RepetitionStructural` | at least 12 bytes with minimal period `p`, at least 3 repeats, `3p <= len` | prints period, repeat count and sampled unit sum |
| `TextStructural` | input passes `probably_text` | prints byte/line/word/character/control statistics and sampled-byte sum/max |
| `BinaryFallback` | always | prints length, sample size, distinct sampled values and sampled-byte sum/max |

Header detection is performed with prefix signatures and actual header fields:

- PNG: width/height big-endian at offsets 16/20; bit depth/color type at 24/25.
- GIF: little-endian width/height at 6/8.
- JPEG: scans markers for SOF dimensions.
- PDF: version bytes 5..8.
- ZIP: entry signature count.
- ELF: class, endianness, machine.
- BMP: signed 32-bit width/height at 18/22.
- WAV: channels and sample rate.
- MP3: ID3 or frame sync.

Sampling is deterministic and evenly spaced across the whole input: `sample(bytes, max)` returns all bytes if `len <= max`, otherwise indices `i * len / max`. Header/text/binary candidates use 64 or 128 sampled bytes; repetition uses one sampled period. The generated program performs real arithmetic over those values.

### 6.1 Candidate selection

`prepare_unit` first parses the input normally. The parsed program is accepted as meaningful when:

- the input is non-empty;
- there are no unknown bytes;
- the program contains an explicit function, a synthesized function with meaningful structure, or a struct/impl;
- it is not just a speculative parse of a recognized container header with no declarations and at least one parser repair.

Canonical and recognizable repaired programs keep parser priority. In a
single-file script whose recovery produced only integer and unit statements
alongside inserted expressions, record hypotheses may compete with legacy
interpretations. Source that exceeds the parser's nesting or operator-chain
guard also enters structural interpretation. Unusually deep or long valid
expressions can hit that guard.

The single-file structural pass builds record hypotheses with source identifiers
and half-open byte ranges. It checks delimiter-separated numeric records,
consecutive lines with a recurring punctuation prefix, and competing
fixed-width layouts. Each numeric column is tested for a constant, affine, or
short periodic relationship against every observed row. Checked relationships
become expressions, constant fields, or a branch for period two. Other columns
use indexed arrays. A layout determines the row operation and its parameters,
and the row count determines the loop bound.

Several independent record groups can compose as calls from one entry point.
Matching punctuation delimiters can also contribute a standalone, verified
parameterless `main` body to a mixed candidate. The compiler renames that body
and calls it before synthesized record groups. This is an experimental local
recovery rule and currently excludes multi-function snippets and repaired
snippets. Arbitrary prose and gaps between selected regions may go unused.

| Level | Additional single-file effort |
| --- | --- |
| 0 | Legacy interpretations only |
| 1 | Up to 4 KiB, one delimited group, fixed widths through 8 |
| 2 | Up to 32 KiB, four delimited groups, fixed widths through 16, mixed regional candidate |
| 3 | Up to 64 KiB, eight delimited groups, fixed widths through 32, competing layouts and bounded IR execution |

The structural pass meters its scan window, each tested fixed width, and
each attempted delimited parse. Delimited groups contain up to 64 records of
up to 512 bytes each. Fixed-width hypotheses contain 4–256 complete records.
Hypotheses are bounded to one delimited layout, the first sufficiently supported
fixed layout, and one mixed candidate. The analysis uses ordered, local evidence.
It does not currently fit approximate long-distance matches or distribution
boundaries. The existing lexer and legacy fallback still contribute independent
work proportional to input size.

Candidate selection deduplicates generated source and verifies new candidates
using the ordinary typed lowering. The static synthesis score starts at 85,
adds one point per 64 attributed record bytes up to 32 points, and subtracts a
bounded residual-array penalty. Preserved code adds eight points. Legacy
candidates retain their preexisting scores. At level 3 a verified run under
interpreter limits adds up to four points with a step-count deduction or loses
twelve on failure. Equal scores preserve generation order. Runtime success under
these limits measures feasibility. Scores and confidence are heuristics.
With no new hypotheses at levels 0–2, legacy priority applies. Directory
combination retains its existing policy.

The chosen source goes through the existing repair, inference and lowering
pipeline. Lowering skips default initialization where an entry-block write
precedes any read of a local.

### 6.2 Confidence and evidence

Every `Interpretation` contains:

```rust
Interpretation {
    kind: InterpretationKind,
    confidence: u8,       // 0..=100
    summary: String,
    evidence: Vec<String>,
    provenance: Vec<Evidence>,
    score: i64,
}
```

Reported confidence is derived from the current run's concrete evidence and repair costs. For canonical source it is `100`; for repaired source it is `100 - 2 * total_repair_cost`, clamped to at least `30`. Structural candidates use fixed evidence-derived values documented in `analyze.rs`.

Structured evidence associates a construct name and observed relationship with
one or more source regions. The explanation distinguishes parsed snippet bodies
from inferred record constructs and prints the competing scores. Original AST
spans and repair logs describe canonical and repaired inputs. Structural IR
clears spans that would otherwise point into generated source. Record-level
ranges show the bytes consulted for a claim. They do not locate individual
operands, delimiters, or compiler support instructions. Source IDs are scoped to
the compilation input, with ID zero used for the single file. The structural pass
consumes byte slices independently of discovery, which leaves support for more
source IDs open without implementing cross-file inference.

### 6.3 Layout and semantic recovery

A single-file candidate can use line breaks and indentation to infer block
boundaries when the original parse needs recovery. The lexer has an alternate
literal interpretation for this candidate. Tokens carry byte spans that index
their original spelling separately from decoded values. The alternate mode
recognizes adjoining literal prefixes, triple-quoted literals and raw escape
spelling. Unknown prefixes, interpolated forms and byte literals are retained
as evidence. The executable projection supports ordinary and raw text with
the existing string type.

Logical statements span balanced delimiters and multiline tokens. A control or
declaration header with a final colon and an indented successor supports a
block. Dedentation ends the block. The recovered statement view records the
enclosing declaration and original spelling, including unresolved dependencies,
member operations, named and variadic arguments, destructuring and membership.
For balanced calls to identifiers and dotted names, the recovery view also
identifies the callee, any simple dotted receiver, and each positional, named,
or spread argument by source range. Nested calls retain separate argument lists.
These classifications are syntactic. The statement view can still contain an
expression needing semantic resolution even when it has no unresolved marker.

A conservative projection converts supported layout into braces, recognizes
simple implicit declarations, and translates common Boolean and range
conventions. It rejects unknown or destructively repaired operations through
strict parsing, ordinary semantic lowering and IR verification. When a whole
projection cannot pass, higher levels can select complete independent layout
regions and recheck them together. For this partial projection, a bounded
dependency pass propagates withheld function names and top-level assignments
to regions that refer to them. It includes simple destructuring targets and
excludes parameters of the current function from global reads. A withheld
write can invalidate a read even when an earlier assignment to that name
survives. The recovery report names the dependency and its defining range.
Analysis is conservative across multiple writes and does not model control-flow
reachability or arbitrary side effects. When a record hypothesis fits literal data
in an unsupported region, the compiler can rank that hypothesis against legacy
structural candidates or add it as a call to a verified partial projection.
The structural call runs before the recovered entry body. Literal provenance
identifies original literal ranges, since decoded offsets do not generally
correspond one-to-one to source bytes.

`--emit-recovered` presents the preserved layout statements. `--explain`
counts projected and withheld statements, unsupported statements, statements containing unresolved
calls, withheld functions and control headers separately. Counts indicate
projection loss, independently of the selected executable's ordinary repair
count. The layout representation does not grant program capabilities or
implement external operations.

At I0 the layout candidate is disabled. I1 considers whole-layout projection
within an 8 KiB window. I2 searches an input of up to 32 KiB for partial
projections and up to two structural literal groups. I3 raises those caps to
64 KiB and four groups and probes competing structural candidates. The pass
meters bytes scanned, projection source validated, and literal analyses.
Directory compilation uses its existing interpretation path.

Limitations include indentation mixed with explicit braces, bound or
interpolated literal semantics, precise cross-statement value tracking,
and richer range arguments. Candidate comparison uses support and verification
gates before existing structural scoring. It does not yet score individual
semantic loss categories against one another. The executable IR is the
authoritative account of execution.

### 6.4 Compositional recovery

At I2 and I3 the layout pass can propose changes to individual statements
before whole-region dependency pruning. A syntactically isolated unresolved
call with no nested calls can be omitted while the surrounding statements
survive. The omitted call and its potentially observable effects remain in
the recovery report. Calls whose values feed assignments or returns still
withhold dependent regions. Emptying a required block can invalidate the
projection. A flat script with evidence of a qualified call can enter this
path without indentation blocks.

A top-level assignment from a byte literal can supply a later loop over the
same binding. The pass requires a single direct write, 4–64 integer rows,
and a constant difference verified across every row. An inferred helper
reconstructs an integer array and returns it to the recovered assignment.
The loop consumes that array in the ordinary typed IR. Explanations attribute
both the literal and its consumer. There are at most four such bindings per
candidate, and a producer is removed if its identified consumer is withheld.

The verification pass treats a recovered script's unit entry as a
call-site constraint source. It reuses the existing bounded signature solver.
Inferred signatures are emitted explicitly when reparsing the annotated source
and lowering at I0 reproduces equivalent verified IR. Compilation can still
select other complete interpretations if a regional hypothesis fails.

The partial or mixed candidate competes with available structural and legacy
alternatives. It loses one point per withheld statement up to twelve points
and another two per omitted standalone call up to eight points. Individual
effects are speculative losses and the score is a heuristic. I3 can use bounded
execution when ranking the competing interpretations. The new work is charged
for token scans, literal checks, candidate validation, and signature analysis.

This pass supports only direct, top-level affine literal bindings. The
dependency analysis still reasons conservatively over complete control and
declaration regions. It cannot salvage an independent return from a function
that contains an unresolved value-producing assignment. No new global type
solver, record-field anti-unification, or binary alignment search is added.


### 6.5 Operation and argument recovery

For a single-file parse that requires recovery, a separate intent candidate
can edit source at lexical statement boundaries. The lexer already retains
raw byte spans, including unknown punctuation. The intent pass uses these
spans to preserve the original contents of inferred strings. It never
reconstructs literal spelling from normalized token values.

A small set of intrinsic arities and visible declarations constrain argument
splitting. For a call without parentheses, the print intrinsic has one
implicit argument. Explicit canonical print calls retain their variadic
semantics. Text recovery requires a text-compatible operation and a plausible
word region. Known bindings, already quoted literals, numbers, booleans,
and arithmetic are kept as expressions. Arguments with commas are split at
top-level comma boundaries. At higher levels, exact-arity sequences of atoms
can also provide argument boundaries. Source statements on subsequent lines
are not consumed as part of an argument.

I0 recognizes direct intrinsic calls. I1 adds visible user signatures. I2
adds unique adjacent transpositions of operation names, bounded nested calls,
simple binding initializer recovery and some same-line statement boundaries.
I3 retains bounded interpreter probes when ranking completed candidates.
The pass caps source length at 4 KiB at I0 and 16 KiB otherwise, visits at most
32 declared signatures of up to eight parameters, and limits rewrites to 32
and argument nesting to four call layers. Individual call regions are limited
to 48 tokens and 512 bytes.

Candidate source goes through strict parsing, semantic lowering and IR
verification before competing with existing statistical and structural
candidates. The intent score starts at 112, adds up to twelve points for
recognized operations, and subtracts up to twenty for recorded repairs.
This is an explicit heuristic. Explanations report the source spans for
the operation and its arguments and distinguish unsupported boundaries,
budget exhaustion, syntax and semantic rejection, and verifier rejection.
Generated positions in rebuilt source are not reported as original IR spans.

The pass resolves a bounded set of whole-file edits. It does not yet rank
multiple ambiguous segmentations, infer imperative prose generally, or
recover independent intent edits across arbitrary unsupported regions. It
conservatively protects visible binding names and avoids interpreting an
unresolved ordinary parenthesized argument as text merely because the
operation accepts strings.

## 7. Semantic repair and inference

After interpretation selection, `repair_program` runs over the merged AST. At level 0 it stops immediately. At level 1 and above it:

- resolves undefined identifiers to nearby symbols where edit distance permits;
- records unknown names for zero-initialized local synthesis;
- checks and repairs calls to unknown functions;
- tracks scopes for nested blocks and loops;
- charges the budget for each search or repair.

`Signature` collection records each function's name, parameter types, return type and whether each was explicit. Type expressions become IR types:

```text
unit ()  bool  int  float  str  byte
i8 i16 i32 i64  u8 u16 u32 u64  f32 f64
[T]      (one level only)
```

Unknown type names are left for inference or repaired to defaults. Nested array types are repaired to `[int]`.

### 7.1 Inference levels

- **Level 0:** no signature inference rounds. Untyped parameter locals default to `int`; untyped returns default to unit. Type names still map where possible.
- **Level 1:** at most 8 local inference rounds. Untyped parameters receive provisional `int`. Return expressions, let bindings and simple expression types are inferred within the function. Call sites are not used to constrain other functions.
- **Level 2:** at most 8 whole-program fixed-point rounds. Call sites constrain parameter types; return types flow to callers. Conflicting constraints are resolved with `common_type` or a deterministic default.
- **Level 3:** level 2 plus bounded candidate execution during interpretation selection.

Every inference action charges `Budget`. `inference_budget` defaults to `100000`. The budget is not a wall-clock timer; it is a deterministic work counter.

`common_type` rules:

- equal types agree;
- numeric types widen to a float if either side is float (`f32` with `f32` stays `f32`; otherwise `float`);
- otherwise a signed integer presence yields `int`, and unsigned-only values yield `u64`;
- arrays unify element-wise;
- other mismatches have no common type.

## 8. Lowering to IR

`lower_program(program, level, budget, file)` performs:

1. signature collection and inference;
2. declaration lowering in source order;
3. pending synthesized function worklist draining (bounded at 4096 entries);
4. entry-point synthesis;
5. default initialization of every non-parameter local in the entry block;
6. module assembly with provenance.

### 8.1 Local initialization

Every non-parameter local receives a deterministic default value at the start of the entry block:

- unit → unit;
- bool → false;
- integer types → 0;
- float types → 0.0;
- string → empty string;
- array → empty array of the declared element type.

This guarantees definite assignment in the verifier and makes every accepted program lowerable.

### 8.2 Entry point

Entry synthesis:

- if a canonical zero-parameter `main` exists, use it;
- if a zero-parameter `main` returns a non-unit value, create a wrapper that calls it and discards the result;
- otherwise create `__probably_entry`, which calls zero-parameter unit functions in source order, or prints a short fallback line when there are none;
- entry must have no parameters and return unit, as enforced by the verifier.

### 8.3 Expression lowering

- Literals become constants, coerced to an expected type when necessary.
- Identifiers resolve through scopes. Unknown identifiers become a synthesized local initialized to a default; assignment to an unknown name creates an implicit mutable local.
- Binary comparisons produce `bool`; `&&`/`||` lower to explicit short-circuit branch blocks.
- Array literals produce `MakeArray`.
- Indexing produces `Index` for arrays. String indexing and non-array indexing are repaired to defaults.
- Assignment to a local emits `Copy` or the appropriate `BinOp`; assignment to an array element emits `SetIndex`.
- Field access is repaired to a default; field semantics are not implemented.
- Ranges used as values are repaired to `0`.
- Calls lower to `Call` after argument padding/discarding. Builtins lower directly to instructions.
- Unknown calls are repaired to a default value after evaluating their arguments.
- Indirect calls are repaired to a default.
- `return` coerces to the declared return type; missing values are synthesized.
- Control flow uses explicit blocks: `if` branches, loop headers, bodies, increments and exits.
- `for` over `start..end` iterates exclusively; over an array it indexes from 0 to `len - 1`. String iteration is not implemented and is repaired to an empty loop.
- `break` and `continue` jump to the innermost loop labels.

### 8.4 Impl handling

Impl methods remain in the AST for pretty-printing and repair traversal but are not lowered. `Program::functions()` enumerates only `Item::Function`, so methods do not become IR functions. This limitation is explicit and tested indirectly by the universal suite.

## 9. IR

The IR is a typed, basic-block, non-SSA representation with mutable locals.

### 9.1 Definitions

```rust
Module {
    functions: Vec<Function>,
    entry: FuncId,
    provenance: Option<String>,
}

Function {
    name: String,
    params: Vec<LocalId>,
    ret: Type,
    locals: Vec<LocalDecl>,
    blocks: Vec<Block>,
    entry: BlockId,
    provenance: Option<Provenance>,
    synthesized: bool,
}

LocalDecl { name, ty, mutable, span }

Block { instrs: Vec<Instr>, term: Terminator }
```

`FuncId`, `LocalId` and `BlockId` are index-based newtypes. `Value` is either a local reference or a constant.

### 9.2 Instructions

```text
Const      dest <- constant
Copy       dest <- value
BinOp      dest <- lhs op rhs
UnOp       dest <- op value
Convert    dest <- convert value from T to U
Call       [dest <-] call function(args)
Print      print value
MakeArray  dest <- [elements...]
Index      dest <- array[index]
SetIndex   array[index] <- value
Len        dest <- len(value)
```

IR `BinOp`: `add sub mul div rem eq ne lt le gt ge min max`.
IR `UnOp`: `neg not sqrt abs`.

### 9.3 Terminators

```text
Jump(block)
Branch { cond, then_block, else_block }
Return(Option<value>)
Unreachable
```

### 9.4 Textual form

`print_module` emits a stable format:

```text
module probably {
  // provenance: <file>
  entry @main

  // file: <file>
  fn @name(%param: type, ...) -> ret {
    local %0: type mut  // source name @span
    block b0:
      ...
      return
  }
}
```

Constants use Rust-like debug formatting for floats and strings. Provenance is function-level, with local spans retained where known. The text form is deterministic and is exercised by determinism tests.

### 9.5 Types

`Type` is a closed enum. `int` is 64-bit and `float` is binary64 by definition. Arrays are one level deep. The verifier rejects nested array types even if a producer somehow constructs them.

## 10. Verifier

`verify(module)` returns `Result<(), Vec<VerifyError>>`.

Module-level checks:

- at least one function;
- entry id in range;
- non-empty function names;
- unique function names;
- entry has no parameters and returns unit.

Per-function checks include:

- at least one block;
- entry block in range;
- no nested array locals;
- parameter locals in range, unique, and mutable;
- every destination local in range;
- every local/constant operand is valid for the instruction;
- branch condition has type `bool`;
- return value matches the declared return type;
- no local is read before definite assignment on every reachable path;
- reachable blocks and terminators are well formed.

The verifier is the gate between lowering and both execution backends. `run` verifies first; `object_bytes` verifies first.

## 11. Reference interpreter

`probably_ir::run(module, limits)` is the reference semantics.

Runtime values:

```text
Unit | Bool(bool) | Int(i64) | Float(f64) | Str(String) | Array(Rc<RefCell<ArrayValue>>)
```

Arrays carry an element type and a vector of runtime values. Arrays are reference values; copying a value copies the handle. Strings are immutable Rust strings and `+` concatenates.

Resource limits:

```rust
ExecLimits {
    max_steps: u64,
    max_output_bytes: usize,
    max_call_depth: usize,
    max_array_len: usize,
}
```

Defaults: 10,000,000 steps, 1 MiB output, depth 64, array length 1,000,000. `ExecLimits::tiny()` uses 50,000 steps, 16 KiB output, depth 32 and 65,536 array elements.

Runtime errors are explicit variants: verification failure, step limit, output limit, call-depth limit, array limit, bounds error, division by zero, invalid module and internal error. A compile-time candidate probe uses stricter limits and treats any runtime error as candidate failure.

Integer semantics are wrapping 64-bit operations. Division and remainder by zero are runtime errors. String comparison is lexicographic. Array indexing is checked. Floats use IEEE-754 arithmetic with `fmod` for remainder where relevant.

## 12. Native code generation

`probably-codegen` verifies the module, translates it with Cranelift, emits an object, and links it with an embedded C runtime using the system `cc`.

### 12.1 Representation

- Integers, booleans, pointers, strings, arrays and unit: `i64`.
- `float`, `f64`, `f32`: `f64` at the ABI, with `f32` rounding after operations.
- Strings: NUL-terminated byte pointers.
- Arrays: pointers to `{ i64 len; i64 data[]; }`, 8 bytes per slot.

`int`/`i64` values are signed in the ABI. Unsigned printing selects `prob_print_u64` for `u64` and for byte/unsigned array kinds where mapped. Comparisons and division select signed or unsigned Cranelift instructions based on the IR type.

### 12.2 Functions and runtime

Every generated function calls `prob_enter` at entry and `prob_leave` before return. The C runtime enforces a call-depth limit of 64 and reports runtime errors to stderr with the prefix:

```text
probably: runtime error: ...
```

The runtime provides:

- allocation and bounds checks for arrays;
- string concatenation, length and comparison;
- integer, unsigned, float, bool, string, unit and array printing;
- division-by-zero reporting;
- `fmod` for float remainder;
- shortest round-trip decimal formatting approximating Rust `Display` for floats.

The runtime source is a compile-time constant embedded with `include_str!`. It is never derived from user input.

### 12.3 Linking

`emit_executable`:

1. checks IR verification;
2. emits an object into a unique temporary directory;
3. writes the embedded runtime source;
4. invokes `$CC` (default `cc`) with the object, runtime and output path;
5. adds `-lm` on Unix;
6. deletes the temporary directory on success or failure.

The temporary directory name includes the process id and a process-local atomic counter. It is not derived from source content.

`emit_object` and `object_bytes` expose object emission without linking.

### 12.4 Native limits and differences

- Strings are NUL-terminated, so embedded NUL bytes do not survive as string content.
- Float printing approximates Rust's shortest round-trip formatting with a bounded buffer; the differential suite covers representative values.
- The native runtime uses `exit(1)` for runtime errors; the CLI's `--run` mode uses the interpreter and exits `3` on a runtime error.
- A working C compiler is required for executable emission. Object emission does not require a linker.

## 13. Compilation pipeline

`compile_bytes` wraps one in-memory `SourceFile` and calls `compile_sources`.

`compile_sources(files, options)`:

- errors only when `files` is empty;
- one file → `compile_single`;
- multiple files → `compile_combined`.

`compile_single`:

1. `prepare_unit`: parse, interpret, repair;
2. lower to IR;
3. pretty-print source;
4. assemble statistics and unit summary.

`compile_combined`:

1. prepare each unit independently;
2. append AST items in deterministic file order;
3. rename structural units' synthesized `main` functions to `unit_<sanitized-name>` with deterministic suffixes;
4. run cross-file repair (duplicate resolution and builtin shadowing);
5. lower the merged program;
6. build a `Directory` interpretation and per-unit summaries.

`CompileOptions`:

```rust
CompileOptions {
    inference_level: u8,       // validated to 0..=3
    inference_budget: u64,     // default 100000
    max_structural_bytes: usize,
    exec_limits: ExecLimits,
}
```

`validated()` clamps the inference level and ensures a non-zero structural byte limit.

### 13.1 Diagnostics and statistics

`CompileOutput` contains the module, final program, reconstructed source, repairs, warnings, interpretation, statistics, unit summaries and the effective options.

`--explain` reports:

- interpretation kind, confidence, summary and evidence;
- per-unit bytes, kind and function count;
- file/byte/function/repair/warning counts;
- inferred function count and structural evidence count;
- candidates executed and inference budget spent/total.

Repair warnings are written to stderr. Inspection output goes to stdout, except explanation, which goes to stderr.

## 14. CLI contract

`probably [OPTIONS] [INPUT]`

- `INPUT` file, directory, or `-` for stdin.
- No input with piped stdin reads stdin.
- No input with a terminal stdin is a usage/environmental error with a helpful message.
- Default mode writes `a.out`.
- Any of `--emit-source`, `--emit-recovered`, `--emit-ir`, `--explain`, `--run` suppresses the default executable unless `-o` is given.
- `--inference-budget=N` and `--output=PATH` forms are accepted in addition to separate arguments.
- Invalid inference level, unknown option, missing option value and extra input are usage errors.

Exit codes: `0` success, `1` environmental error, `2` usage error, `3` bounded runtime error under `--run`.

## 15. Determinism and security invariants

The implementation maintains these invariants:

1. No source-content failure. Every parser, inference and lowering path has a deterministic fallback.
2. No source execution. The native backend never maps input bytes as code and the compiler never invokes shell commands derived from input.
3. Verified execution. Both interpreter and codegen call the verifier before executing or translating.
4. Deterministic ordering. Directory entries, candidate lists, repairs, functions, blocks and locals are ordered deterministically.
5. Bounded work. Inference, candidate probes, interpretation, output, call depth and array length are bounded.
6. No inferred capabilities. The language surface has print and pure computation; it does not expose filesystem, process, network or foreign-function APIs.
7. Trusted runtime. The embedded C runtime is a fixed compiler artifact, not generated from source bytes.

One subtlety: the compiler necessarily reads the input path and writes the requested output path. Those are user-supplied environmental actions, not capabilities inferred from source bytes.

## 16. Testing strategy

### Unit and integration suites

- **probably-syntax:** lexing, repair, pretty-printing, discovery and diagnostic tests.
- **probably-ir:** verifier, interpreter, runtime limit, text-format and type tests.
- **probably-compiler:** pipeline, inference-level distinctness, structural candidate tests, path and directory tests.
- **probably-codegen:** object emission unit test and end-to-end native differential tests against the interpreter, including runtime errors.
- **probably-cli:** help/version, usage errors, missing input, stdin, emit modes, native vs interpreted output, inference levels, runtime exit code, recursive directories and deterministic IR.
- **Universal integration suite:** every byte value, deterministic random binaries across lengths, repeated/periodic inputs, container headers, invalid UTF-8, malformed sources, contradictory declarations, canonical stability across inference levels, determinism, directory resolution, symlink handling, duplicate file names, input-not-executed, and bounded runaway recursion.

### Commands

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets
cargo test --workspace
```

Native tests invoke the system C compiler. In an environment without one, those tests fail at link time with an explicit error; the rest of the workspace remains testable.

## 17. Known limitations

- Struct fields, struct construction and impl methods are not lowered.
- Arrays are one level deep.
- Strings are UTF-8 in IR; invalid UTF-8 and embedded NULs in string literals are lossy.
- String indexing, string iteration, slicing and numeric-to-string conversion are not implemented.
- No closures, generics, traits, modules/imports, exceptions, pattern matching or ownership.
- No debug info, source maps or incremental compilation.
- No package manager or separate standard library.
- The verifier and semantics are tested but not formally verified.
- Native float formatting is an approximation of Rust `Display`, not a byte-for-byte guarantee for every possible value.
- Cross-file resolution is a flat namespace with deterministic duplicate repair, not a module system.

## 18. Future work

1. Struct and impl semantics, including field access and method lowering.
2. A byte-accurate string representation in IR and native code, including NUL-safe strings.
3. String operations: indexing, slicing, iteration and conversions.
4. Nested arrays and a richer collection model.
5. Source excerpts and replacement rendering in diagnostics.
6. More structural recognizers with evidence and safe summarization.
7. Formal or property-based verification of verifier invariants and integer edge cases.
8. Optional object-file CLI output and target selection.
9. A module system and qualified names.
10. Debug information and source maps.
