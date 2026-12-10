# The Probably Standard

*A short, normative document. One page, if your font is small and your patience is large.*

## Article 0: Scope

This standard specifies the Probably programming language and the obligations of a conforming Probably implementation. It is normative. It is also short. Where it is ambiguous, the reference implementation is normative; where the reference implementation is wrong, this standard is normative; where both are wrong, the input was probably a JPEG.

## Article 1: Totality

1. Every finite sequence of bytes is a valid Probably program.
2. Compilation MUST NOT fail because of the contents of the source.
3. Compilation MAY fail only for environmental reasons: a path that does not exist, a directory that cannot be read, a linker that cannot be found, or an operator who has run out of patience.
4. An implementation that rejects a source file is non-conforming. An implementation that rejects the *environment* is merely having a bad day.

## Article 2: Determinism

1. Two identical inputs, options and environments MUST produce identical reconstructed source, IR, repair order and observable behaviour.
2. Randomness, wall-clock time, network access, licensed imagination and language models MUST NOT influence compilation.
3. "It compiles differently on Tuesdays" is a defect, not a feature.

## Article 3: Canonical syntax

1. A canonical program is one that parses with zero repairs.
2. A canonical program MUST retain its semantics at every inference level.
3. A canonical program MUST NOT be silently reinterpreted as a structural description of something else, however compelling the something else may be.
4. The canonical form uses `fn`, braces, `let`, `let mut`, `if`, `else`, `while`, `for`, `in`, `return`, `break` and `continue`. Semicolons and many type annotations are optional. This is not an invitation to omit braces and then complain.

## Article 4: Types

1. Every expression has exactly one type, except in the privacy of its own inference round.
2. The types are: unit, `bool`, `int`, `float`, `str`, `byte`, `i8`, `i16`, `i32`, `i64`, `u8`, `u16`, `u32`, `u64`, `f32`, `f64`, and one-level arrays `[T]`.
3. `int` is 64-bit two's complement. `float` is IEEE-754 binary64. This is stated once and is not negotiable at run time.
4. Integer arithmetic wraps. Division or remainder by zero MUST produce a bounded runtime error, not a spontaneous philosophy.
5. Arrays are one level deep. `[[int]]` is repaired to `[int]` with a warning rather than a philosophical discussion about nesting.

## Article 5: Repair

1. Non-canonical but recognizable source MAY be repaired. Repair MUST be costed, deterministic and reported.
2. Repair SHALL address, at minimum: misspelled keywords, missing delimiters, missing operators, missing parameters, undefined symbols, wrong argument counts, incompatible types, missing returns, contradictory declarations and alternate conventions.
3. A repair MUST NOT turn a canonical program into a different canonical program.
4. A repair is a warning, not an error. Errors are for the environment. Warnings are for the source. Insults are for the commit message.

## Article 6: Interpretation

1. Source that is plausibly a program SHALL be interpreted as a program.
2. Data that is recognizably not a program MAY be interpreted structurally, using its actual bytes: container headers, progressions, repetition, text statistics, or a general binary summary.
3. A structural interpretation MUST use the real input bytes in its computation.
4. A structural interpretation MUST NOT emit an empty program, embed unused input, hash the input into arbitrary behaviour, or select from a fixed catalogue of prewritten programs.
5. "It is probably a PNG" is an interpretation, not an excuse.

## Article 7: IR and verification

1. Compilation SHALL produce an explicit typed IR with explicit control flow, locals and signatures.
2. The IR MUST be verified before interpretation or native execution.
3. Verification SHALL check valid function, local and block references, definite assignment, return types and entry-point shape.
4. Unverified IR is not to be executed, translated, printed with pride, or described as done.

## Article 8: Execution

1. The interpreter is the reference semantics.
2. Native code generation, where provided, SHALL consume the same verified IR.
3. Compile-time execution and `--run` execution MUST be bounded in steps, output, call depth and array length.
4. A bounded runtime error is a runtime error. It is not a compilation failure and MUST NOT be reported as one.
5. Source bytes MUST NEVER be executed, mapped as machine code, passed to a shell, or used to infer filesystem, network or process capabilities.

## Article 9: Inference

1. Inference SHALL be deterministic and bounded by an explicit work budget.
2. Exhausting the budget SHALL degrade gracefully; it SHALL NOT fail compilation.
3. Inference levels `-I0` through `-I3` SHALL be genuinely distinct in behaviour:
   - `-I0`: parser recovery only; no signature inference.
   - `-I1`: intraprocedural inference.
   - `-I2`: whole-program fixed-point inference.
   - `-I3`: `-I2` plus bounded execution-based candidate ranking.
4. An inference level that differs from another only in its documentation is non-conforming.

## Article 10: Directories

1. Directory compilation SHALL discover files deterministically, recursively and in lexical order.
2. Symbolic links SHALL NOT be followed. Special files SHALL be skipped. Access outside the given tree SHALL NOT occur.
3. Cross-file resolution SHALL be deterministic. Duplicate names SHALL be resolved by a deterministic rule, not by whichever file the filesystem felt like returning first.
4. An entry point SHALL be synthesized when one is needed.

## Article 11: Safety

1. The compiler SHALL NOT execute source bytes.
2. The compiler SHALL NOT treat source bytes as machine code.
3. The compiler SHALL NOT infer shell, network or process capabilities from source bytes.
4. The compiler MAY read the input it was asked to read and write the output it was asked to write. That is the whole capability surface. There is no `unsafe`, no ownership system, and no escape hatch.

## Article 12: Honesty

1. An implementation SHALL document what it implements and what it does not.
2. A feature that parses but does not execute SHALL be described as such.
3. A limitation described as "future work" SHALL NOT be presented as a feature.
4. The phrase "probably works" is acceptable in the name of the language and nowhere else.

## Article 13: Conformance

An implementation is conforming if it satisfies Articles 1 through 12, produces a verified module for every source it is given, and does not claim to have done more than it did. The reference implementation in this repository is the working definition of "probably conforming".

---

*Probably: every byte is a program. Some of them are even good programs.*
