//! Static analysis of JavaScript and TypeScript modules for Next.js.
//!
//! Each analysis takes source text and returns plain data, so it does not need
//! to share an AST with other compiler passes. The analyses use SWC Next (the
//! `swc_next_*` crates) and keep the behavior of the SWC v1 implementations
//! that they replace, including their quirks. Comments that start with
//! "SWC v1:" describe a quirk that is kept on purpose.

mod parse;
mod source_pos;

pub mod ast_buffer;
pub mod edge_runtime;
pub mod module_exports;
pub mod react_compiler;

pub use parse::{ParseError, SourceLang};
pub use source_pos::LineCol;
