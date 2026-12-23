//! `callchain!` — a `MethodBody` running a chain of native calls, expanding to
//! an `Emitter::build(..)`: [`parse`] holds the grammar, [`codegen`] the
//! expansion.

mod codegen;
mod parse;
#[cfg(test)]
mod tests;

pub use codegen::expand;
pub use parse::CallChain;
