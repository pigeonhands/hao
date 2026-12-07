//! Per-protector deobfuscators.
//!
//! Each submodule implements the [`Deobfuscator`](crate::Deobfuscator) strategy
//! for one obfuscator, driving the protector-agnostic [`engine`](crate::engine)
//! passes. Add a new protector by adding a submodule here and registering it
//! with [`Pipeline::with`](crate::Pipeline::with).

pub mod catalog;
pub mod detect;
pub mod passes;

pub mod confuserex;
pub mod haoobf;

pub use confuserex::ConfuserEx;
pub use haoobf::HaoObf;
