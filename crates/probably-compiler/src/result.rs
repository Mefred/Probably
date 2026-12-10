//! Compiler result types.

use crate::options::CompileOptions;
use probably_ir::Module;
use probably_syntax::{Program, Repair, Span, Warning};
use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InterpretationKind {
    /// Unmodified canonical source.
    Canonical,
    /// Recognizable source with one or more costed repairs.
    Repaired,
    /// Empty input.
    Empty,
    /// Text that is not a Probably program; statistics were interpreted.
    TextStructural,
    /// A recognizable container/format header.
    HeaderStructural,
    /// An arithmetic/quadratic/geometric progression.
    ProgressionStructural,
    /// A repeated or periodic region.
    RepetitionStructural,
    /// General input-derived binary fallback.
    BinaryFallback,
    /// Program synthesized from recurring source regions.
    Synthesized,
    /// Multiple compilation units combined.
    Directory,
}

impl InterpretationKind {
    pub fn label(self) -> &'static str {
        match self {
            InterpretationKind::Canonical => "canonical",
            InterpretationKind::Repaired => "repaired",
            InterpretationKind::Empty => "empty",
            InterpretationKind::TextStructural => "text-structural",
            InterpretationKind::HeaderStructural => "header-structural",
            InterpretationKind::ProgressionStructural => "progression-structural",
            InterpretationKind::RepetitionStructural => "repetition-structural",
            InterpretationKind::BinaryFallback => "binary-fallback",
            InterpretationKind::Synthesized => "synthesized",
            InterpretationKind::Directory => "directory",
        }
    }

    pub fn is_canonical(self) -> bool {
        matches!(self, InterpretationKind::Canonical)
    }

    pub fn is_structural(self) -> bool {
        matches!(
            self,
            InterpretationKind::TextStructural
                | InterpretationKind::HeaderStructural
                | InterpretationKind::ProgressionStructural
                | InterpretationKind::RepetitionStructural
                | InterpretationKind::BinaryFallback
                | InterpretationKind::Synthesized
                | InterpretationKind::Empty
        )
    }
}

#[derive(Clone, Debug)]
pub struct Interpretation {
    pub kind: InterpretationKind,
    /// 0..=100, derived from concrete evidence and repair costs.
    pub confidence: u8,
    pub summary: String,
    pub evidence: Vec<String>,
    pub provenance: Vec<crate::structure::Evidence>,
    pub recovery: Option<crate::recovery::Recovery>,
    /// Internal ranking score used when comparing candidates.  Reported values
    /// are always derived from this run, never invented.
    pub score: i64,
}

impl Interpretation {
    pub fn new(
        kind: InterpretationKind,
        confidence: u8,
        summary: impl Into<String>,
        score: i64,
    ) -> Self {
        Self {
            kind,
            confidence,
            summary: summary.into(),
            evidence: Vec::new(),
            provenance: Vec::new(),
            recovery: None,
            score,
        }
    }

    pub fn with_evidence(mut self, evidence: Vec<String>) -> Self {
        self.evidence = evidence;
        self
    }
}

#[derive(Clone, Debug, Default)]
pub struct CompileStats {
    pub files: usize,
    pub input_bytes: usize,
    pub functions: usize,
    pub repairs: usize,
    pub warnings: usize,
    pub inferred_functions: usize,
    pub structural_evidence: usize,
    pub budget_spent: u64,
    pub budget_total: u64,
    pub interpreted_candidates: usize,
}

#[derive(Clone, Debug)]
pub struct UnitSummary {
    pub name: String,
    pub bytes: usize,
    pub kind: InterpretationKind,
    pub functions: usize,
}

#[derive(Clone, Debug)]
pub struct CompileOutput {
    pub module: Module,
    /// Final reconstructed program, including synthesized functions.
    pub program: Program,
    pub source: String,
    pub repairs: Vec<Repair>,
    pub warnings: Vec<Warning>,
    pub interpretation: Interpretation,
    pub stats: CompileStats,
    pub units: Vec<UnitSummary>,
    pub options: CompileOptions,
}

impl CompileOutput {
    pub fn repair_log(&self) -> String {
        let mut out = String::new();
        for repair in &self.repairs {
            out.push_str(&format!(
                "{} [{}; cost {}] at {}: {}\n",
                "warning",
                repair.kind.label(),
                repair.cost,
                repair.span.location(),
                repair.message
            ));
        }
        for warning in &self.warnings {
            out.push_str(&format!(
                "note at {}: {}\n",
                warning.span.location(),
                warning.message
            ));
        }
        out
    }
}

#[derive(Clone, Debug)]
pub enum CompileError {
    Io { path: String, message: String },
    NoInput(String),
    Internal(String),
}

impl fmt::Display for CompileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CompileError::Io { path, message } => write!(f, "{path}: {message}"),
            CompileError::NoInput(message) => f.write_str(message),
            CompileError::Internal(message) => write!(f, "internal compiler error: {message}"),
        }
    }
}

impl std::error::Error for CompileError {}

#[derive(Clone, Debug)]
pub struct SpanNote {
    pub span: Span,
    pub message: String,
}
