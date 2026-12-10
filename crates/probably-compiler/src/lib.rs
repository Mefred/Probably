//! Probably compiler: interpretation, inference, repair, lowering and the
//! public compilation pipeline.
//!
//! `compile_bytes` is total: every byte sequence produces a verified module.

pub mod analyze;
pub mod expr;
mod intent;
pub mod lower;
pub mod options;
pub mod pipeline;
pub mod recovery;
pub mod repair;
pub mod result;
pub mod sig;
pub mod structure;

pub use options::{Budget, CompileOptions};
pub use pipeline::{compile_bytes, compile_path, compile_sources};
pub use result::{
    CompileError, CompileOutput, CompileStats, Interpretation, InterpretationKind, UnitSummary,
};
pub use sig::{common_type, Signature};
