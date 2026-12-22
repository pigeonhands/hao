//! Reflection roots for the `reflect` feature. See [`hao::reflect`] for the
//! pattern: a consumer walks these shapes to reach every reflected type.
//!
//! The stateful [`Pipeline`](crate::Pipeline) and the [`Deobfuscator`] trait
//! objects are opaque; the reflected types are the plain data a run takes and
//! gives back.
//!
//! [`Deobfuscator`]: crate::Deobfuscator

use facet::{Facet, Shape};

/// The reflected types of hao-deob: what a detection says
/// ([`Detection`](crate::Detection), [`DetectionResult`](crate::DetectionResult)),
/// what a run reports ([`ProgressEvent`](crate::ProgressEvent) and its
/// [`ProgressEventValue`](crate::ProgressEventValue),
/// [`PipelineReport`](crate::PipelineReport)), and what a deobfuscator
/// declares and is handed ([`BlockInputs`](crate::BlockInputs),
/// [`RunOptions`](crate::RunOptions)).
pub fn roots() -> &'static [&'static Shape] {
    &[
        <crate::Detection as Facet>::SHAPE,
        <crate::DetectionResult as Facet>::SHAPE,
        <crate::ProgressEvent as Facet>::SHAPE,
        <crate::ProgressEventValue as Facet>::SHAPE,
        <crate::PipelineReport as Facet>::SHAPE,
        <crate::BlockInputs as Facet>::SHAPE,
        <crate::RunOptions as Facet>::SHAPE,
    ]
}
