//! Pseudo-C# from IL, in the stages of ILSpy's pipeline: normalize the
//! opcodes, split basic blocks, simulate the stack into expression trees,
//! inline and add sugar, recover control structures, name locals and emit.

// The stages are wired into the C# writer in a later change.
#![allow(dead_code)]

mod ast;
mod blocks;
mod inline;
mod names;
mod normalize;
mod stack;
mod structure;
mod types;
