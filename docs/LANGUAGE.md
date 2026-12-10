# The Probably language

Probably is a small statically typed language with Rust-shaped declarations and braces, Python-shaped literals and iteration, and no ownership system. This document describes the canonical language and the explicit conveniences the compiler accepts when source is almost, but not quite, canonical.

The compiler is total over source bytes. Everything in this document describes canonical behaviour; when a program departs from it, the compiler repairs the program rather than rejecting it. Repairs are reported as warnings.

## A first program

```probably
fn main() {
    print("hello, probably")
}
```

Run it with the interpreter:

```sh
probably hello.pb --run
```

Or compile it natively:

```sh
probably hello.pb -o hello
./hello
```

A program is executed by calling `main`. `main` takes no parameters and returns unit. If no suitable entry point exists, the compiler synthesizes one; if top-level statements exist, they are wrapped in a synthesized `main`.

## Lexical structure

### Bytes, not Unicode code points

Source is a byte sequence. The lexer consumes every byte exactly once. Bytes that do not form a token become unknown regions and are passed to the interpretation and repair stages. Source does not need to be valid UTF-8.

Diagnostics and text heuristics use a lossy UTF-8 view, but the primary source representation is bytes.

### Whitespace and comments

Whitespace separates tokens. Comments are:

```probably
// line comment

/* block comment
   /* nested block comments are supported */
*/

# an alternative line comment (at file start, or before whitespace/shebang)
```

`#`-comments are deliberately conservative: a `#` in the middle of a token stream without following whitespace is not silently swallowed, so arbitrary binary data remains visible to structural analysis.

### Identifiers

```text
identifier = (ASCII letter | "_") { ASCII letter | digit | "_" }
```

Identifiers are ASCII. Keywords are reserved:

```text
fn let mut if else for in while return break continue
struct impl self true false
```

### Numbers

```probably
42
1_000_000
0xff
0b1010
0o755
3.14
6.022e23
1.5e-9
```

Decimal, hexadecimal, binary and octal integer literals are supported, with underscores. Integer values are 64-bit; out-of-range literals are repaired to `0` with a warning. Float literals produce `float` values.

### Strings

String literals use double quotes. Single-quoted strings are also accepted and are treated as strings, with a repair warning.

```probably
"hello"
 'also a string'
"tab:\t newline:\n nul:\0 quote:\" slash:\\"
"\x41"        // byte 0x41
"\u{1F600}"   // Unicode scalar value, encoded as UTF-8
```

Supported escapes: `\n`, `\r`, `\t`, `\0`, `\\`, `\"`, `\'`, `\xNN` (one byte), and `\u{...}` (Unicode scalar encoded as UTF-8). Unknown escapes keep the escaped character and produce a repair.

The lexer stores string payloads as bytes. The IR string type is a UTF-8 `String`, so invalid byte sequences in string literals are represented lossily at lowering time. This is a documented limitation, not a compilation failure.

## Types

| Type | Meaning |
| --- | --- |
| `unit` or `()` | The unit type. |
| `bool` | Boolean. |
| `int` | Default signed integer, **64-bit two's complement**. |
| `float` | Default floating point, **IEEE-754 binary64**. |
| `str` | UTF-8 string value. |
| `byte` | Byte-sized unsigned integer in the type system. |
| `i8`, `i16`, `i32`, `i64` | Signed integers of the stated width. |
| `u8`, `u16`, `u32`, `u64` | Unsigned integers of the stated width. |
| `f32`, `f64` | Floating-point values of the stated width. |
| `[T]` | A one-level array of `T`. |

Arrays are one level deep in this version. A nested array type such as `[[int]]` is repaired to `[int]` with a warning.

Type names are not inferred from spelling. Unknown type names are repaired: at inference level 0 they become a default, and at level 1 or above the declaration is marked for inference with a warning.

## Declarations

### Functions

```probably
fn add(a: int, b: int) -> int {
    return a + b
}
```

- Parameter types and the return type are optional.
- A function body is a braced block.
- `return` with no value is allowed in a unit function.
- A block may end in a tail expression. In a non-unit function, the tail expression is the result; in a unit function it is evaluated and discarded.
- A missing return in a non-unit function is repaired by returning a default value.
- Duplicate and contradictory declarations are resolved deterministically. The first declaration of a name wins; later ones are renamed or repaired as appropriate.

### Local bindings

```probably
let x = 1
let mut total = 0
let name: str = "probably"
let empty
```

- `let mut` creates a mutable binding. Plain `let` is immutable in the source model; assignment to it is repaired.
- The type annotation is optional. Without one, the initializer's type is used.
- Without an initializer or annotation, `int` is inferred and a default value is synthesized.
- Missing `=` before an initializer is repaired.
- Variables must be defined before use. An undefined identifier is repaired to a synthesized zero-initialized local of a default type, with a warning.

Parameters are mutable in the IR representation for implementation simplicity. The source language has no ownership or borrowing.

### Structs and impls

```probably
struct Point {
    x: int
    y: int
}

impl Point {
    fn magnitude(self) -> int {
        return 0
    }
}
```

Structs and impls parse, pretty-print and round-trip. Field and method semantics are **not implemented** in this version:

- `impl` methods are not lowered into the module.
- Field access (`self.x`, `point.x`) is repaired to a default value of the expected type.
- Struct construction is not implemented.

They exist so that canonical declarations are not mistaken for noise, and so that future versions can add semantics without changing the grammar.

## Statements

```probably
let x = 1
x = 2
x += 3
print(x)
return x
if x > 0 { print("positive") } else { print("not positive") }
while x > 0 { x -= 1 }
for i in 0..10 { print(i) }
for value in values { print(value) }
{ print("a block") }
break
continue
```

- Semicolons are optional statement terminators.
- `if` takes a condition expression and a braced block, optionally followed by `else if` or `else` with a braced block. A single unbraced statement is accepted and wrapped into a block with a repair.
- `while` repeats while its condition is true.
- `for` iterates over an exclusive integer range `start..end` or an array. Ranges may omit the start (`..end`) or the end (`start..`); a missing end is repaired to an empty range. String iteration is parsed but repaired to an empty loop.
- `break` and `continue` apply to the innermost loop.
- Bare blocks introduce a scope for local bindings.
- An `else` without a matching `if` is discarded with a repair.

### Top-level statements

Statements outside any function are collected and wrapped in a synthesized `main`:

```probably
print("hello")
print(1 + 2)
```

This compiles as a repaired program with a synthesized entry point.

## Expressions

### Literals and collections

```probably
42
3.14
true
false
"text"
()
[1, 2, 3]
[]
```

Array literals contain expressions of a common type. Empty arrays have an inferred element type when context supplies one, or default to `[int]`.

### Operators (highest to lowest precedence)

| Precedence | Operators |
| --- | --- |
| highest | call `f(...)`, index `a[i]`, field `a.b` |
| unary | `-x`, `!x`, unary `+x` |
| multiplicative | `*`, `/`, `%` |
| additive | `+`, `-` |
| comparison | `==`, `!=`, `<`, `<=`, `>`, `>=` |
| logical | `&&`, then `||` |
| assignment | `=`, `+=`, `-=`, `*=`, `/=`, `%=` (right-associative) |

- `&&` and `||` short-circuit.
- Comparison yields `bool`.
- `+` concatenates when either operand is a string. Both operands are coerced to `str`, but the only implemented string coercion is identity, so a non-string operand is replaced by `""` with a repair. Numeric-to-string conversion is not implemented.
- Assignment targets are locals or array elements.
- Array indexing is bounds-checked at run time.
- Division or remainder by zero is a bounded runtime error, not a compile-time failure.

### Ranges

```probably
0..10
..10
0..
```

Ranges are intended for `for` loops. A range used as an ordinary value lowers to a default value with a repair.

### Calls and builtins

User-defined functions are called by name. The following builtins are available:

| Builtin | Meaning |
| --- | --- |
| `print(a, b, ...)` | Prints each argument on its own line. With no arguments it prints an empty line. |
| `len(x)` | Length of an array or string, as `int`. |
| `sqrt(x)` | Square root as `float`. |
| `abs(x)` | Absolute value of a numeric expression. |
| `min(a, b)` / `max(a, b)` | Minimum/maximum of two compatible numeric expressions. |
| `int(x)` | Convert to `int`. |
| `float(x)` | Convert to `float`. |
| `bool(x)` | Convert to `bool` (`0`/empty is false, otherwise true). |
| `byte(x)` | Convert to `byte`. |
| `str(x)` | Identity on strings. Other conversions are not implemented and are repaired to `""`. |

Unknown calls are repaired: each argument is evaluated, then the call is replaced with a default value of the expected type. Wrong argument counts are repaired by padding with defaults or discarding extra arguments.

## Evaluation semantics

- `int` arithmetic is 64-bit wrapping arithmetic. Division and remainder by zero are runtime errors. Signed remainder truncates toward zero.
- `float` arithmetic follows IEEE-754. `f32` values are rounded after each operation.
- Comparisons on signed integer types are signed; comparisons on unsigned types are unsigned. The interpreter and native backend share the same rules for the tested surface.
- Boolean operations do not perform arithmetic; using a boolean where a number is required is repaired or converted where documented.
- Array indexing checks `0 <= index < len` and raises a bounded runtime error otherwise.
- Arrays are reference values in the IR and native runtime. Assigning an array does not deep-copy it. There is no ownership or borrow checking.
- Strings are immutable values in the source model; `+` concatenates. In native code strings are NUL-terminated C strings.
- Unit has a single value, printed as `()`.

Runtime errors are not compilation failures. The compiler still produces a verified module; if execution reaches a division by zero, out-of-bounds access, exhausted step budget, call-depth limit or output limit, the interpreter reports a bounded runtime error. The CLI exits with code `3` for such errors under `--run`.

## Alternate conventions and repair

The repair engine recognizes common near-miss conventions:

| Input | Repair |
| --- | --- |
| `def`, `func`, `function`, `fun` | Treated as `fn` with a warning. |
| `:` after a function or loop signature | Treated as the start of the body. |
| Missing `{`, `}`, `(`, `)`, `[`, `]` | Inserted at a plausible boundary. |
| Missing quotes | Closed at end of line or input. |
| Single-quoted strings | Treated as string literals. |
| Misspelled keywords (`fnn`, `pritn`, `iff`, ...) | Recognized by bounded edit distance and corrected. |
| Missing `=` in `let` | Inserted. |
| Missing `in` in `for` | Inserted. |
| Undefined identifier | Synthesized zero-initialized local; an unknown call evaluates its arguments and yields a default value. |
| Wrong argument count | Missing arguments defaulted; extras discarded. |
| Missing return value | Default value inserted. |
| Incompatible type use | Converted when a conversion exists; otherwise a default is substituted. |

Repairs are deterministic and costed. They never turn a canonical program into a different canonical program: a valid program with no repairs bypasses speculative reinterpretation and retains its semantics at every inference level.

## Inference levels

Inference is deterministic and bounded by `--inference-budget`.

- `-I0`: Parser-level recovery only. No signature inference. An untyped parameter is `int`; an untyped return is unit. Unknown type names become defaults.
- `-I1`: Local inference. Untyped parameters are provisionally `int`; return expressions, locals and simple expression types are inferred within each function. Identifier repair and symbol search are enabled.
- `-I2` (default): Whole-program fixed-point inference. Call sites constrain parameter types across functions; returns flow back to callers. Contradictions are resolved to a common type or a deterministic default.
- `-I3`: Everything in `-I2`, plus bounded execution of competing structural candidates. Candidates that run successfully under strict compile-time limits can outrank candidates with more evidence but less executable behaviour.

Inference exhaustion degrades gracefully. It does not abort compilation.

## What “every byte sequence is valid” means

It means the compiler always has a deterministic next step:

- empty input produces a small empty-input program;
- plausible source is parsed and repaired;
- recognizable binary containers are summarized from their real header fields and sampled bytes;
- arithmetic, quadratic and geometric progressions become loops that print their terms;
- periodic data becomes a program that reports its period and unit sum;
- general text becomes line/word/byte statistics plus sampled-byte arithmetic;
- everything else becomes a general binary summary using evenly spaced samples of the real input.

None of those fallback programs embed unused input, choose randomly, hash the input into arbitrary behaviour, or pick from a fixed catalogue. They compile through the same lexer, parser, inference, lowering, verification and execution path as human-written source.

## Future language work

The next language features would be, in rough order:

1. Struct construction, field access and method lowering.
2. String indexing, slicing and numeric-to-string conversion.
3. Nested arrays and a proper collection model.
4. Modules/imports and cross-file name qualification beyond the current flat namespace.
5. Optional diagnostics with source excerpts and repair replacements rendered back into source.
6. Formal specification and differential testing of integer edge cases.
