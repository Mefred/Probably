# The Probably Standard

*PLS-1 — Probably normative.*

## Article 1 — Source

Every finite sequence of bytes is valid Probably source code.

## Article 2 — Compilation

The implementation SHALL determine what the source code probably means and produce an executable program.

Compilation MUST NOT fail because of the source. Environmental failures are permitted.

## Article 3 — Interpretation

Interpretation SHALL be deterministic, bounded, and derived from the source.

Unambiguous programs SHALL retain their semantics. Ambiguity SHALL be resolved rather than rejected.

## Article 4 — Execution

Every selected interpretation SHALL have defined semantics.

Source bytes MUST NOT be executed directly.

## Article 5 — Diagnostics

Diagnostics MAY express concern.

Concern SHALL NOT constitute grounds for rejecting source code.

## Article 6 — Conformance

The compiler has a known bug whereby it considers everything to be source code.

Fixing this bug constitutes a violation of this standard.

---

*End of standard. This document is also source code.*
