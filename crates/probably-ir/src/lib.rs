//! Strict typed IR, verifier, textual form and reference interpreter.

pub mod interp;
pub mod ir;
pub mod text;
pub mod types;
pub mod verify;

pub use interp::{run, ExecLimits, RunOutput, RuntimeError};
pub use ir::*;
pub use text::print_module;
pub use types::Type;
pub use verify::{verify, VerifyError};
