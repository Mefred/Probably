//! Byte-native source handling, lexing, parsing and canonical reconstruction.
//!
//! Every byte sequence is accepted.  The frontend records uncertainty as
//! costed repairs instead of fatal errors.

pub mod ast;
pub mod diagnostic;
pub mod lexer;
pub mod parser;
pub mod pretty;
pub mod source;
pub mod token;

pub use ast::*;
pub use diagnostic::{edit_distance_bounded, similarity_cost, Repair, RepairKind, Span, Warning};
pub use lexer::{lex, LexOutput};
pub use parser::{parse, ParseOutput};
pub use pretty::{pretty_expr, pretty_program, pretty_program_with_files};
pub use source::{discover, probably_text, sanitize_name, Discovered, DiscoveryLimits, SourceFile};
pub use token::{Token, TokenKind};
