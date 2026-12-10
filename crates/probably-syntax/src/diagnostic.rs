//! Shared source-location and repair types.
//!
//! Probably treats every source-level problem as a *repair opportunity*.  There
//! are no fatal source diagnostics anywhere in the compiler.  A [`Repair`] is a
//! concrete, costed edit or inference decision that was made while trying to
//! understand the input.

use std::fmt;

/// A half-open byte range into a single source file.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Span {
    pub start: usize,
    pub end: usize,
}

impl Span {
    pub const fn new(start: usize, end: usize) -> Self {
        Self { start, end }
    }

    pub const fn empty(at: usize) -> Self {
        Self { start: at, end: at }
    }

    pub const fn len(self) -> usize {
        self.end.saturating_sub(self.start)
    }

    pub const fn is_empty(self) -> bool {
        self.start == self.end
    }

    pub fn merge(self, other: Span) -> Span {
        Span {
            start: self.start.min(other.start),
            end: self.end.max(other.end),
        }
    }

    /// Display a compact `start..end` form used by diagnostics.
    pub fn location(self) -> String {
        if self.is_empty() {
            format!("{}", self.start)
        } else {
            format!("{}..{}", self.start, self.end)
        }
    }
}

impl fmt::Debug for Span {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}..{}", self.start, self.end)
    }
}

/// What kind of recovery decision was made.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RepairKind {
    /// A missing delimiter was inserted.
    InsertDelimiter,
    /// An unexpected token was replaced.
    ReplaceToken,
    /// An unexpected token was discarded.
    RemoveToken,
    /// A misspelled keyword was recognized.
    CorrectKeyword,
    /// A misspelled identifier was resolved to a nearby symbol.
    CorrectIdentifier,
    /// A missing expression was synthesized.
    InsertExpression,
    /// A missing operator was inserted.
    InsertOperator,
    /// A variable declaration was synthesized.
    SynthesizeVariable,
    /// A function declaration was synthesized.
    SynthesizeFunction,
    /// A type was inferred where none was written.
    InferType,
    /// A missing return value was synthesized.
    InsertReturn,
    /// A value was converted to a compatible type.
    CoerceType,
    /// An entry point was synthesized.
    SynthesizeEntryPoint,
    /// An interpretation was derived from structural input evidence.
    Structural,
    /// Bytes were not understood in the current textual interpretation.
    IgnoreBytes,
    /// Some other documented recovery decision.
    Other,
}

impl RepairKind {
    pub fn label(self) -> &'static str {
        match self {
            RepairKind::InsertDelimiter => "delimiter insertion",
            RepairKind::ReplaceToken => "token replacement",
            RepairKind::RemoveToken => "token removal",
            RepairKind::CorrectKeyword => "keyword correction",
            RepairKind::CorrectIdentifier => "identifier correction",
            RepairKind::InsertExpression => "expression synthesis",
            RepairKind::InsertOperator => "operator insertion",
            RepairKind::SynthesizeVariable => "variable synthesis",
            RepairKind::SynthesizeFunction => "function synthesis",
            RepairKind::InferType => "type inference",
            RepairKind::InsertReturn => "return synthesis",
            RepairKind::CoerceType => "type coercion",
            RepairKind::SynthesizeEntryPoint => "entry point synthesis",
            RepairKind::Structural => "structural inference",
            RepairKind::IgnoreBytes => "unrecognized bytes",
            RepairKind::Other => "recovery",
        }
    }
}

/// A single costed inference decision.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Repair {
    pub kind: RepairKind,
    /// Relative cost.  Lower is better.  Costs are deterministic and are used
    /// both for reporting and (eventually) for candidate ranking.
    pub cost: u32,
    pub message: String,
    pub span: Span,
    /// Optional textual replacement.  Empty spans mean "insert here".
    /// `None` means the repair is semantic and has no direct source edit.
    pub replacement: Option<String>,
}

impl Repair {
    pub fn new(kind: RepairKind, cost: u32, message: impl Into<String>, span: Span) -> Self {
        Self {
            kind,
            cost,
            message: message.into(),
            span,
            replacement: None,
        }
    }

    pub fn with_replacement(mut self, replacement: impl Into<String>) -> Self {
        self.replacement = Some(replacement.into());
        self
    }

    pub fn is_source_edit(&self) -> bool {
        self.replacement.is_some()
    }
}

/// A non-repair observation.  Warnings are always source-safe.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Warning {
    pub message: String,
    pub span: Span,
}

impl Warning {
    pub fn new(message: impl Into<String>, span: Span) -> Self {
        Self {
            message: message.into(),
            span,
        }
    }
}

/// Damerau-Levenshtein distance, bounded to keep inference cheap.
///
/// The implementation uses two rows and returns `limit + 1` once it is certain
/// the distance exceeds `limit`.  Adjacent transpositions cost one, which makes
/// `pritn` -> `print` a single edit.
pub fn edit_distance_bounded(a: &str, b: &str, limit: usize) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    if a.len().abs_diff(b.len()) > limit {
        return limit + 1;
    }
    let mut prev_prev = vec![0usize; b.len() + 1];
    let mut prev = vec![0usize; b.len() + 1];
    let mut cur = vec![0usize; b.len() + 1];
    for (j, slot) in prev.iter_mut().enumerate() {
        *slot = j;
    }
    for i in 1..=a.len() {
        cur[0] = i;
        let mut row_min = cur[0];
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let mut v = (prev[j] + 1).min(cur[j - 1] + 1).min(prev[j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                v = v.min(prev_prev[j - 2] + 1);
            }
            cur[j] = v;
            row_min = row_min.min(v);
        }
        if row_min > limit {
            return limit + 1;
        }
        std::mem::swap(&mut prev_prev, &mut prev);
        std::mem::swap(&mut prev, &mut cur);
    }
    let d = prev[b.len()];
    if d > limit {
        limit + 1
    } else {
        d
    }
}

/// Deterministic similarity helper used to rank candidate symbols.
pub fn similarity_cost(needle: &str, candidate: &str) -> Option<u32> {
    let max_len = needle.chars().count().max(candidate.chars().count());
    let limit = if max_len <= 4 {
        1
    } else if max_len <= 8 {
        2
    } else {
        3
    };
    let d = edit_distance_bounded(needle, candidate, limit);
    if d <= limit {
        Some(d as u32)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transposition_is_one_edit() {
        assert_eq!(edit_distance_bounded("pritn", "print", 3), 1);
    }

    #[test]
    fn rejects_far_names() {
        assert_eq!(similarity_cost("elephant", "print"), None);
    }
}
