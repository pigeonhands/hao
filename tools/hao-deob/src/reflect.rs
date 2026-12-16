//! Reflection roots for the `reflect` feature. See [`hao::reflect`] for the
//! pattern: a consumer walks these shapes to reach every reflected type.
//!
//! The stateful [`Pipeline`](crate::Pipeline) and the [`Deobfuscator`] trait
//! objects are opaque; the reflected types are the [`Detection`] result enum
//! and the [`ProgressEvent`] a run reports.
//!
//! [`Deobfuscator`]: crate::Deobfuscator
//! [`Detection`]: crate::Detection
//! [`ProgressEvent`]: crate::pipeline::ProgressEvent

use facet::{Facet, Shape};

/// The reflected types of hao-deob: the [`Detection`](crate::Detection) enum
/// and the [`ProgressEvent`](crate::pipeline::ProgressEvent) a run reports.
pub fn roots() -> &'static [&'static Shape] {
    &[
        <crate::Detection as Facet>::SHAPE,
        <crate::pipeline::ProgressEvent as Facet>::SHAPE,
    ]
}
