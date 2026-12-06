//! Reflection roots for the `reflect` feature. See [`hao::reflect`] for the
//! pattern: a consumer walks these shapes to reach every reflected type.
//!
//! The stateful [`Pipeline`](crate::Pipeline) and the [`Deobfuscator`] trait
//! objects are opaque; the only reflected type is the [`Detection`] result enum.
//!
//! [`Deobfuscator`]: crate::Deobfuscator
//! [`Detection`]: crate::Detection

use facet::{Facet, Shape};

/// The reflected types of hao-deob (the [`Detection`](crate::Detection) enum).
pub fn roots() -> &'static [&'static Shape] {
    &[<crate::Detection as Facet>::SHAPE]
}
