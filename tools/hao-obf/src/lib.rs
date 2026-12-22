//! Obfuscates .NET assemblies with [`hao`], implementing common protection
//! techniques (symbol renaming, control-flow flattening, ...) as pure IL and
//! metadata transforms.
//!
//! You load a [`Module`] with hao, apply protections, and write it back out.
//! The default build depends only on hao and is fully static: every runtime
//! helper a protection needs is emitted as IL (or calls the BCL), never a
//! compiled C# shim.
//!
//! Output carries no provenance marker by default (a recognizable stamp is an
//! anti-obfuscation tell); opt in with [`Obfuscator::with_marker`] to stamp
//! [`marker::MARKER_ATTRIBUTE`].
//!
//! # Independence from deobfuscation
//!
//! hao-obf and any deobfuscator (including a hao-based one) are independent
//! adversaries. This crate chooses its IL and metadata purely for runtime
//! correctness and resistance to analysis — never so that something can reverse
//! it. Obfuscation strength is never traded away to keep a deobfuscator working;
//! correctness is verified by *executing* the obfuscated assembly, not by
//! round-tripping it back through a deobfuscator.
//!
//! ```no_run
//! use hao::prelude::*;
//! use hao_obf::Obfuscator;
//!
//! fn main() -> Result<(), hao_obf::Error> {
//!     let mut module = Module::from_path_no_resolve("input.dll")?;
//!     Obfuscator::all().obfuscate(&mut module)?;
//!     module.write_to_path("protected.dll")?;
//!     Ok(())
//! }
//! ```
//!
//! # Scope
//!
//! The crate runs the configured protection pipeline (and optionally stamps the
//! provenance marker). Built-ins span symbol renaming, control-flow flattening,
//! constant/string encryption, reference and field proxies, opaque predicates,
//! anti-debug/anti-ILDASM, type scrambling, RSA-signed integrity and (opt-in,
//! per-method) VM virtualization — all pure IL/metadata transforms. See the
//! [`protections`] module for the full set.

#![cfg_attr(docsrs, feature(doc_cfg))]
#![warn(missing_docs)]

mod error;
pub mod marker;
pub mod pipeline;
pub mod protections;
#[cfg(feature = "reflect")]
pub mod reflect;
pub mod rng;
mod unique_names;

pub use error::{Error, Result};
pub use pipeline::{PassStat, Scope};
pub use protections::builtin::BuiltinProtection;

use hao::Module;
use std::any::Any;

use pipeline::{Context, NoProgress, Progress, Protection, Symbol};
use protections::metadata_tricks;

/// The default seed for a run (ASCII `hao_obf`). A fixed value keeps runs
/// reproducible; override it with [`Obfuscator::with_seed`].
const DEFAULT_SEED: u64 = 0x0068_616F_5F6F_6266;

/// Applies a set of protections to a [`Module`].
///
/// Build one with [`Obfuscator::all`] (every built-in) or [`Obfuscator::new`]
/// (empty), then call
/// [`obfuscate`](Obfuscator::obfuscate) on a loaded module. By default the
/// output carries no provenance marker; opt in with
/// [`with_marker`](Obfuscator::with_marker).
#[derive(Debug)]
pub struct Obfuscator {
    seed: u64,
    protections: Vec<Registered>,
    /// Whether to stamp the [`marker`] provenance attribute on the output.
    /// Off by default: a recognizable "obfuscated by hao-obf" stamp is itself an
    /// anti-obfuscation tell, so emitting it is an explicit opt-in via
    /// [`with_marker`](Self::with_marker).
    mark: bool,
    /// A full strong-name key to sign the written output with (the `signing`
    /// feature). When unset, a module that carries a public key is delay-signed.
    #[cfg(feature = "signing")]
    signing_key: Option<hao::dotnet::SnkKey>,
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
            mark: false,
            #[cfg(feature = "signing")]
            signing_key: None,
        }
    }

    /// Enables (or disables) stamping the [`marker`] provenance attribute
    /// (`ObfuscatedByHaoAttribute`) on the output. Off by default — a
    /// recognizable stamp is an anti-obfuscation tell, so it is opt-in. Enable it
    /// when you *want* the output identifiable as hao-obf's (e.g. to let a
    /// cooperating deobfuscator detect it).
    pub fn with_marker(mut self, enabled: bool) -> Self {
        self.mark = enabled;
        self
    }

    /// An obfuscator with a curated subset of the built-in protections, at
    /// their default settings, in the recommended order (arithmetic, constants,
    /// MBA, interleaved MBA, reference proxy, field proxy, rename, anti-debug,
    /// control-flow, opaque predicates, type scramble, anti-ILDASM).
    ///
    /// This is deliberately *not* every protection: the heavy or opt-in ones —
    /// VM virtualization ([`protections::vm`]), RSA-signed
    /// [`integrity`](protections::integrity), the whole-assembly
    /// [`compressor`](protections::compressor), body encryption, and the
    /// literal passes that duplicate a default's axis
    /// ([`constant_pool`](protections::constant_pool) overlaps `constants`,
    /// [`opaque_field`](protections::opaque_field) overlaps `opaque`) — are left
    /// out so the default run stays cheap and avoids redundant work. Add them
    /// explicitly with [`add_protection`](Self::add_protection) /
    /// [`add_protection_for`](Self::add_protection_for).
    pub fn all() -> Self {
        BuiltinProtection::default_set()
            .into_iter()
            .fold(Self::new(), |o, p| o.add_protection(p))
    }

    /// Sets the seed for this run's random choices.
    pub fn with_seed(mut self, seed: u64) -> Self {
        self.seed = seed;
        self
    }

    /// Signs the written output with a full strong-name key (parse one from an
    /// `sn -k` SNK blob via [`hao::dotnet::SnkKey::from_snk`]). Requires the
    /// `signing` feature.
    ///
    /// Without a key, output is still delay-signed when the module carries a
    /// strong-name public key (e.g. a compressor stub that inherited one from
    /// the packed assembly): the signature slot and `STRONG_NAME_SIGNED` flag
    /// are reserved so a later `sn -R` can complete the signature.
    #[cfg(feature = "signing")]
    pub fn with_signing_key(mut self, key: hao::dotnet::SnkKey) -> Self {
        self.signing_key = Some(key);
        self
    }

    /// The key [`write`](Self::write) signs with: a user-supplied full SNK signs
    /// for real; otherwise a public-only key recovered from the module's assembly
    /// delay-signs. `None` leaves the output unsigned.
    #[cfg(feature = "signing")]
    fn resolve_signing_key(&self, module: &Module) -> Option<hao::dotnet::SnkKey> {
        if let Some(key) = &self.signing_key {
            return Some(key.clone());
        }
        let public_key = module.assembly.as_ref()?.get().public_key.clone();
        if public_key.is_empty() {
            return None;
        }
        hao::dotnet::SnkKey::from_snk(&public_key).ok()
    }

    /// Writes the sort-dependent metadata tables unsorted (advertising
    /// `SORTED = 0`). Runtime-legal — the CLR re-sorts on load — but it trips
    /// naive parsers that assume the standard order. Off by default; applies to
    /// all output written through [`write`](Self::write).
    ///
    /// Registers a [`metadata_tricks::UnsortedTables`] protection, whose
    /// write-time [`on_write`](Protection::on_write) performs the trick;
    /// equivalent to `add_protection(metadata_tricks::UnsortedTables::new())`.
    pub fn with_unsorted_tables(self) -> Self {
        self.add_protection(metadata_tricks::UnsortedTables::new())
    }

    /// Appends an extra, unreferenced metadata stream the CLR ignores — a cheap
    /// decoy that breaks tools assuming the fixed five-stream set. Off by
    /// default; applies to all output written through [`write`](Self::write).
    ///
    /// Registers a [`metadata_tricks::DecoyStream`] protection, whose write-time
    /// [`on_write`](Protection::on_write) performs the trick; equivalent
    /// to `add_protection(metadata_tricks::DecoyStream::new())`.
    pub fn with_decoy_stream(self) -> Self {
        self.add_protection(metadata_tricks::DecoyStream::new())
    }

    /// Shadows the `#Strings` heap with a second, same-named stream carrying
    /// perturbed decoy content, placed before the genuine heap. Runtime-legal —
    /// the CoreCLR runtime binds each heap to the *last* stream of its name, so
    /// the genuine heap wins — but a parser that takes the *first* stream of a
    /// name (dnlib, dnSpy, de4dot) resolves every index into garbage. Off by
    /// default; applies to all output written through [`write`](Self::write).
    ///
    /// Registers a [`metadata_tricks::ShadowHeap`] protection, whose write-time
    /// [`on_write`](Protection::on_write) performs the trick; equivalent to
    /// `add_protection(metadata_tricks::ShadowHeap::new())`.
    pub fn with_shadow_heap(self) -> Self {
        self.add_protection(metadata_tricks::ShadowHeap::new())
    }

    /// Shrinks the PE data-directory count so the CLR-runtime-header directory
    /// (index 14) is no longer advertised; a tool that locates the metadata
    /// through that directory must fall back to scanning for the `BSJB` root.
    /// Off by default; applies to all output written through
    /// [`write`](Self::write). Its runtime-legality depends on the loader, so
    /// verify the output executes on your target runtimes before relying on it.
    ///
    /// Registers a [`metadata_tricks::ShrinkDataDirectories`] protection, whose
    /// write-time [`on_write`](Protection::on_write) performs the trick;
    /// equivalent to `add_protection(metadata_tricks::ShrinkDataDirectories::new())`.
    pub fn with_shrink_data_directories(self) -> Self {
        self.add_protection(metadata_tricks::ShrinkDataDirectories::new())
    }

    /// Appends a protection, run after the ones already added. Works for both
    /// the built-ins ([`protections`]) and your own types.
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
        if self.mark {
            marker::mark(module)?;
        }
        let (symbols, stats) = {
            let mut cx = Context::new(module, self.seed, progress);
            let protections: Vec<(&dyn Protection, &Scope)> = self
                .protections
                .iter()
                .map(|r| (r.protection.as_ref(), &r.scope))
                .collect();
            pipeline::run_all(&mut cx, &protections)?;
            (cx.symbols, cx.stats)
        };
        // Every protection injects runtime types with fixed names; a run over
        // already-obfuscated input would inject colliding ones. Make them
        // unique again — a no-op when there was nothing to collide with.
        unique_names::make_top_level_names_unique(module);
        Ok(Report { symbols, stats })
    }

    /// Writes `module`, applying any write-side hooks the protections provide
    /// (e.g. the anti-tamper trailer) and the configured write options:
    /// strong-name [signing](Self::with_signing_key) and the opt-in metadata
    /// tricks ([unsorted tables](Self::with_unsorted_tables), [decoy
    /// stream](Self::with_decoy_stream)). Use this instead of [`Module::write`]
    /// after obfuscating, so those take effect; with none of them configured it
    /// is equivalent to [`Module::write`].
    pub fn write(&self, module: &Module) -> Result<Vec<u8>> {
        // Each protection configures the write in protection (registration)
        // order, typically by registering write-time hooks. The writer runs
        // every hook's `on_metadata` (mid-build) and `on_image_bytes`
        // (post-serialize) in that order, so a protection can inject metadata
        // tricks or final-image edits when its output is serialized.
        let mut options = hao::dotnet::WriterOptions::default();
        for r in &self.protections {
            r.protection.on_write(&mut options);
        }

        #[cfg(feature = "signing")]
        if let Some(key) = self.resolve_signing_key(module) {
            options = options.with_signing_key(key);
        }

        Ok(module.write_with_options(options)?)
    }
}

/// What an obfuscation run produced, beyond the mutated module.
#[derive(Debug, Default, Clone)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct Report {
    /// Name changes recorded by the rename protection, old to new.
    pub symbols: Vec<Symbol>,
    /// Per-pass counts each protection reported, in run order (see
    /// [`PassStat`]). One protection may contribute several entries.
    pub stats: Vec<PassStat>,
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

/// The README, so its examples are compiled as doctests.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
