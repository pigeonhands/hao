//! Obfuscates .NET assemblies with [`hao`], implementing common protection
//! techniques (symbol renaming, control-flow flattening, ...) as pure IL and
//! metadata transforms.
//!
//! You load a [`Module`] with hao, apply protections, and write it back out.
//! The default build depends only on hao and is fully static: every runtime
//! helper a protection needs is emitted as IL (or calls the BCL), never a
//! compiled C# shim.
//!
//! This crate is the counterpart of a hao-based deobfuscator: output is stamped
//! with a marker attribute ([`marker::MARKER_ATTRIBUTE`]) so a deobfuscator can
//! detect and reverse it.
//!
//! ```no_run
//! use hao::prelude::*;
//! use hao_obf::Obfuscator;
//!
//! let mut module = Module::from_path_no_resolve("input.dll")?;
//! Obfuscator::all().obfuscate(&mut module)?;
//! module.write_to_path("protected.dll")?;
//! # Ok::<(), hao_obf::Error>(())
//! ```
//!
//! # Scope
//!
//! The crate stamps the marker attribute and runs the configured protection
//! pipeline. Built-ins span symbol renaming, control-flow flattening,
//! constant/string encryption, reference and field proxies, opaque predicates,
//! anti-debug/anti-ILDASM, type scrambling, RSA-signed integrity and (opt-in,
//! per-method) VM virtualization — all pure IL/metadata transforms. See the
//! [`protections`] module for the full set.

#![cfg_attr(docsrs, feature(doc_cfg))]
#![warn(missing_docs)]

pub mod blocks;
mod error;
pub mod marker;
pub mod pipeline;
pub mod protections;
#[cfg(feature = "reflect")]
pub mod reflect;
pub mod rng;

pub use error::{Error, Result};
pub use pipeline::Scope;
pub use protections::builtin::BuiltinProtection;

use hao::Module;
use std::any::Any;

use pipeline::{Context, NoProgress, Progress, Protection, Symbol};
use protections::{
    anti_debug, anti_ildasm, constants, controlflow, field_proxy, opaque, reference_proxy, rename,
    typescramble,
};

/// The default seed for a run (ASCII `hao_obf`). A fixed value keeps runs
/// reproducible; override it with [`Obfuscator::with_seed`].
const DEFAULT_SEED: u64 = 0x0068_616F_5F6F_6266;

/// Applies a set of protections to a [`Module`].
///
/// Build one with [`Obfuscator::all`] (every built-in) or [`Obfuscator::new`]
/// (empty), then call
/// [`obfuscate`](Obfuscator::obfuscate) on a loaded module. Every obfuscated
/// module is stamped with a marker attribute first.
#[derive(Debug)]
pub struct Obfuscator {
    seed: u64,
    protections: Vec<Registered>,
}

/// A registered protection plus the method [`Scope`] it runs against.
#[derive(Debug)]
struct Registered {
    protection: Box<dyn Protection>,
    scope: Scope,
}

impl Default for Obfuscator {
    fn default() -> Self {
        Self::new()
    }
}

impl Obfuscator {
    /// An obfuscator with no protections. Enable them with [`all`](Self::all) or
    /// build a pipeline with [`add_protection`](Self::add_protection).
    pub fn new() -> Self {
        Self {
            seed: DEFAULT_SEED,
            protections: Vec::new(),
        }
    }

    /// An obfuscator with a curated subset of the built-in protections, at
    /// their default settings, in the recommended order (constants, reference
    /// proxy, field proxy, rename, anti-debug, control-flow, opaque predicates,
    /// type scramble, anti-ILDASM).
    ///
    /// This is deliberately *not* every protection: the heavy or opt-in ones —
    /// VM virtualization ([`protections::vm`]), RSA-signed
    /// [`integrity`](protections::integrity), the field/constant-pool and MBA
    /// passes — are left out so the default run stays cheap and broadly safe.
    /// Add them explicitly with [`add_protection`](Self::add_protection) /
    /// [`add_protection_for`](Self::add_protection_for).
    pub fn all() -> Self {
        Self::new()
            .add_protection(constants::Constants::default())
            .add_protection(reference_proxy::ReferenceProxy::default())
            .add_protection(field_proxy::FieldProxy::default())
            .add_protection(rename::Rename::default())
            .add_protection(anti_debug::AntiDebug::default())
            .add_protection(controlflow::ControlFlow::default())
            .add_protection(opaque::OpaquePredicates::default())
            .add_protection(typescramble::TypeScramble::default())
            .add_protection(anti_ildasm::AntiIlDasm::default())
    }

    /// Sets the seed for this run's random choices.
    pub fn with_seed(mut self, seed: u64) -> Self {
        self.seed = seed;
        self
    }

    /// Appends a protection, run after the ones already added. Works for both
    /// the built-ins ([`protections`](crate::protections)) and your own types.
    pub fn add_protection(mut self, protection: impl Protection + 'static) -> Self {
        self.protections.push(Registered {
            protection: Box::new(protection),
            scope: Scope::All,
        });
        self
    }

    /// Appends a protection that runs only against the methods matching `scope`
    /// (a [`Scope::named`]/[`Scope::method`]/[`Scope::matching`] predicate). Use
    /// this to apply a heavy protection — e.g. VM virtualization — to a few
    /// hand-picked methods instead of the whole module.
    pub fn add_protection_for(
        mut self,
        protection: impl Protection + 'static,
        scope: Scope,
    ) -> Self {
        self.protections.push(Registered {
            protection: Box::new(protection),
            scope,
        });
        self
    }

    /// Removes every protection of type `T` from the pipeline, e.g.
    /// `.remove_protection::<protections::controlflow::ControlFlow>()`.
    pub fn remove_protection<T: Protection>(mut self) -> Self {
        let target = std::any::TypeId::of::<T>();
        self.protections
            .retain(|r| Any::type_id(r.protection.as_ref()) != target);
        self
    }

    /// Applies the configured protections to `module` in place, silently,
    /// discarding the [`Report`].
    pub fn obfuscate(&self, module: &mut Module) -> Result<()> {
        self.obfuscate_with(module, &mut NoProgress).map(drop)
    }

    /// Applies the configured protections to `module`, reporting progress, and
    /// returns a [`Report`] (e.g. the recorded name changes).
    ///
    /// `progress` may be any [`Progress`] sink, including a closure
    /// `|e: &pipeline::ProgressEvent| { ... }`.
    pub fn obfuscate_with(
        &self,
        module: &mut Module,
        progress: &mut dyn Progress,
    ) -> Result<Report> {
        marker::mark(module)?;
        let mut cx = Context::new(module, self.seed, progress);
        let protections: Vec<(&dyn Protection, &Scope)> = self
            .protections
            .iter()
            .map(|r| (r.protection.as_ref(), &r.scope))
            .collect();
        pipeline::run_all(&mut cx, &protections)?;
        Ok(Report {
            symbols: cx.symbols,
        })
    }

    /// Writes `module`, applying any write-side hooks the protections provide
    /// (e.g. the anti-tamper trailer). Use this instead of [`Module::write`]
    /// after obfuscating, so those hooks take effect; with no such protection it
    /// is equivalent to [`Module::write`].
    pub fn write(&self, module: &Module) -> Result<Vec<u8>> {
        let mut hooks: Vec<Box<dyn hao::dotnet::WriterHook>> = self
            .protections
            .iter()
            .filter_map(|r| r.protection.writer_hook())
            .collect();
        if hooks.is_empty() {
            return Ok(module.write()?);
        }
        struct Chain<'a>(&'a mut [Box<dyn hao::dotnet::WriterHook>]);
        impl hao::dotnet::WriterHook for Chain<'_> {
            fn on_image_bytes(&mut self, bytes: &mut Vec<u8>) -> hao::error::Result<()> {
                for h in self.0.iter_mut() {
                    h.on_image_bytes(bytes)?;
                }
                Ok(())
            }
        }
        let mut chain = Chain(&mut hooks);
        Ok(module.write_with_hook(&mut chain)?)
    }
}

/// What an obfuscation run produced, beyond the mutated module.
#[derive(Debug, Default, Clone)]
pub struct Report {
    /// Name changes recorded by the rename protection, old to new.
    pub symbols: Vec<Symbol>,
}

impl Report {
    /// The symbol map as `old\tnew` lines, sorted — the contents of a
    /// `symbols.map` file. Empty when nothing was renamed.
    pub fn symbols_map(&self) -> String {
        let mut lines: Vec<String> = self
            .symbols
            .iter()
            .map(|s| format!("{}\t{}", s.old, s.new))
            .collect();
        lines.sort();
        lines.join("\n")
    }
}
