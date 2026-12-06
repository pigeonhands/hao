//! `hao-vm` — a sandboxed static .NET IL evaluator built on [`hao`].
//!
//! It interprets method bodies without any runtime: it never calls the target,
//! touches the real heap, or starts threads. Two layers share one [`Value`]
//! model:
//!
//! - [`emul`] — an abstract emulator over a model stack: it folds constant
//!   arithmetic, bitwise/shift/conversion ops, arrays and managed pointers, and
//!   yields [`Unknown`](value::Value::Unknown) for anything it can't resolve
//!   (loads, calls). It never follows control flow — one straight-line pass.
//! - [`interp`] — a bounded concrete interpreter that *does* follow branches and
//!   loops (under a step budget) and can execute in-module static/generic calls,
//!   static fields, `RuntimeHelpers.InitializeArray` (FieldRVA), a modeled
//!   `MemoryStream`, and the pure `Encoding`/`Buffer` helpers. It is enough to
//!   run the self-contained decoders obfuscators emit.
//!
//! This is a *static analysis* evaluator — a tool for const-folding, decryption
//! and IL analysis — not a conformant CLR: it has no GC, threading, reflection
//! or exception semantics, and models only the BCL surface analysis needs. It
//! depends on nothing but `hao`, so it builds for `wasm32`.
//!
//! # Layout
//!
//! - [`value`] — the [`Value`] model shared by both layers.
//! - [`emul`] — the abstract emulator (one straight-line instruction at a time).
//! - [`interp`] — the concrete, control-flow-following interpreter.
//! - `intrinsics` — the BCL methods the interpreter models directly, the
//!   extension point for new library support (crate-internal).
//! - `opcodes` — opcode classification driving interpretability (crate-internal).

pub mod emul;
pub mod interp;
pub mod value;

mod intrinsics;
mod opcodes;

pub use emul::Emulator;
pub use interp::{eval, eval_with_budget, eval_with_statics, is_interpretable, StaticStore};
pub use value::{Array, ByteStream, TextEncoding, Value};
