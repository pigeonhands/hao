//! `callchain!` — parse and codegen. Reproduces the former `macro_rules!`
//! expansion (an `Emitter::build(..)` yielding a `MethodBody`) exactly, so the
//! public behaviour is unchanged.

mod codegen;
mod parse;

pub use codegen::expand;
pub use parse::CallChain;
