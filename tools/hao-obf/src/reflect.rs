//! Reflection roots for the `reflect` feature. See [`hao::reflect`] for the
//! pattern: a consumer walks these shapes to reach every reflected type.
//!
//! These are the plain protection-config types a consumer (e.g. a scripting
//! host) constructs to configure the obfuscator — the stateful [`Obfuscator`]
//! and the trait objects are opaque and not reflected.
//!
//! [`Obfuscator`]: crate::Obfuscator

use facet::{Facet, Shape};

use crate::pipeline::ProgressEvent;
use crate::protections::builtin::BuiltinProtection;
use crate::protections::constants::Constants;
use crate::protections::controlflow::{ControlFlow, Mode};
use crate::protections::rename::{NameMode, Rename};
use crate::protections::typescramble::{Aggression, TypeScramble};

/// The protection-config structs and enums, plus the [`ProgressEvent`] a run
/// reports, as facet shapes.
pub fn roots() -> &'static [&'static Shape] {
    &[
        <Constants as Facet>::SHAPE,
        <Rename as Facet>::SHAPE,
        <NameMode as Facet>::SHAPE,
        <ControlFlow as Facet>::SHAPE,
        <Mode as Facet>::SHAPE,
        <TypeScramble as Facet>::SHAPE,
        <Aggression as Facet>::SHAPE,
        <ProgressEvent as Facet>::SHAPE,
        <BuiltinProtection as Facet>::SHAPE,
        <crate::Report as Facet>::SHAPE,
    ]
}
