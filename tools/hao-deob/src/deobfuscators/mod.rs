//! The single deobfuscation concept and every unit built on it.
//!
//! hao-deob is a decompilation engine with one trait — [`Deobfuscator`] — and two
//! kinds of unit, organized here as peers:
//!
//! - [`generic`] — the protector-agnostic *leaf* deobfuscators, each wrapping one
//!   reusable engine algorithm ([`crate::engine`]) as a composable unit:
//!   block-scoped [`Mba`](generic::Mba)/[`Cflow`](generic::Cflow)/
//!   [`Cleanup`](generic::Cleanup)/[`Inline`](generic::Inline)/
//!   [`PruneLocals`](generic::PruneLocals), and module-scoped
//!   [`Unpack`](generic::Unpack)/[`VmDevirt`](generic::VmDevirt)/
//!   [`StringDecrypt`](generic::StringDecrypt)/[`ProxyInline`](generic::ProxyInline)/
//!   [`Unflatten`](generic::Unflatten)/[`DeadCode`](generic::DeadCode).
//! - [`protectors`] — the named protector composites ([`ConfuserEx`](protectors::ConfuserEx),
//!   [`Babel`](protectors::Babel), …), each a [`Group`](group::Group) of the units it
//!   needs plus a [`detect`](Deobfuscator::detect).
//!
//! The [`Group`](group::Group) combinator composes units into bigger units and is
//! itself a [`Deobfuscator`], so groups nest; it owns the shared per-method block
//! fixpoint. The engine ([`crate::engine`]) holds the *algorithms* (the "how");
//! this module holds the *deobfuscators* (the "what to run").

use hao::Module;

use crate::engine::blocks::Blocks;
use crate::pipeline::{Detection, Progress};
use crate::Result;

pub mod generic;
pub mod group;
mod options;
pub mod protectors;
pub(crate) mod simplify;

pub use options::RunOptions;

/// What the result of a [`deobfuscate_block`](Deobfuscator::deobfuscate_block)
/// hook depends on, from narrowest to widest.
///
/// A hook that left a method alone leaves it alone again while its inputs stay
/// the same, so the engine's repeated rounds skip a method that settled until
/// one of the inputs its hooks declare here changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
pub enum BlockInputs {
    /// Only the [`Blocks`] it is given. Also what a unit without a block hook
    /// declares.
    Blocks,
    /// The [`Blocks`], and the result of evaluating the in-module static methods
    /// they call.
    EvaluatedCallees,
    /// Anything else: other methods, the module's types, or state the unit keeps
    /// (such as an analysis its module hook stored).
    Module,
}

/// A unit of deobfuscation. Implement it to teach the engine a new undo step or a
/// new protector, then compose it into a [`Group`](group::Group) or register it on
/// a [`Pipeline`](crate::Pipeline).
///
/// A unit does its work through one (or both) of two hooks:
/// - [`deobfuscate`](Self::deobfuscate) — module-scoped work (unpack, devirtualize,
///   decrypt strings, drop dead types).
/// - [`deobfuscate_block`](Self::deobfuscate_block) — per-method work over the block
///   graph (MBA/control-flow/cleanup); the engine owns the block graph and the
///   per-method fixpoint, so a block-scoped unit never rebuilds [`Blocks`] itself.
///
/// A leaf unit usually implements one hook; a unit that both analyzes the module
/// and rewrites its methods implements both — the module hook (`&mut self`) stashes
/// the analysis in the unit's own fields and the block hook reads it. The
/// [`Group`](group::Group) combinator implements [`deobfuscate`](Self::deobfuscate)
/// to drive its members through both phases.
pub trait Deobfuscator {
    /// A short human-readable name, e.g. `"ConfuserEx"`. Also the identity of a
    /// member of a [`Group`](group::Group), which takes one member per name.
    fn name(&self) -> &str;

    /// How confidently this unit recognizes `module` as something it should act on.
    /// A [`Group`](group::Group) runs a member's [`deobfuscate`](Self::deobfuscate)
    /// only when this is not [`NotDetected`](Detection::NotDetected). The default is
    /// [`Certain`](Detection::Certain) — a leaf transform that simply no-ops when its
    /// target construct is absent is always "applicable".
    fn detect(&self, _module: &Module) -> Detection {
        Detection::Certain
    }

    /// Module-scoped undo work, in place; returns whether it changed anything (the
    /// signal that drives the enclosing group's re-run loop, and that has it look at
    /// every method again). Takes `&mut self`, so
    /// an analysis step can stash results (decrypt maps, recovered tables) in the
    /// unit's own fields for its [`deobfuscate_block`](Self::deobfuscate_block) hook
    /// to read. Reports through `progress`. Default: nothing — a purely
    /// block-scoped unit implements `deobfuscate_block` instead.
    fn deobfuscate(&mut self, _module: &mut Module, _progress: &mut dyn Progress) -> Result<bool> {
        Ok(false)
    }

    /// [`deobfuscate`](Self::deobfuscate) under the limits of the run it is
    /// part of. A [`Pipeline`](crate::Pipeline) and a
    /// [`Group`](group::Group) call this hook; the default ignores `options`
    /// and calls [`deobfuscate`](Self::deobfuscate). Implement it in a unit
    /// that one of the limits applies to, or that runs other units and has to
    /// pass the limits on.
    fn deobfuscate_with_options(
        &mut self,
        module: &mut Module,
        _options: &RunOptions,
        progress: &mut dyn Progress,
    ) -> Result<bool> {
        self.deobfuscate(module, progress)
    }

    /// Per-method, block-scoped undo work over the mutable block graph; returns
    /// whether it changed anything. The engine owns the block graph and the
    /// per-method fixpoint (see [`Group`](group::Group)), so a block-scoped unit
    /// only implements this hook and never rebuilds [`Blocks`] itself. Runs after
    /// the module phase, so it may read state the [`deobfuscate`](Self::deobfuscate)
    /// hook stashed. Default: nothing.
    fn deobfuscate_block(&self, _blocks: &mut Blocks) -> bool {
        false
    }

    /// Whether a block-scoped unit iterates in the value/control-flow fixpoint
    /// (`true`, the default) or runs once *after* it settles (`false` — e.g. local
    /// pruning, which must see the final set of referenced locals).
    fn in_fixpoint(&self) -> bool {
        true
    }

    /// What [`deobfuscate_block`](Self::deobfuscate_block) reads to decide its
    /// result. The default, [`Module`](BlockInputs::Module), makes no promise, so
    /// every round runs the hook (and those grouped with it) over every method
    /// again; a narrower answer lets later rounds skip the methods that settled.
    fn block_inputs(&self) -> BlockInputs {
        BlockInputs::Module
    }

    /// How many times one [`Pipeline`](crate::Pipeline) run may run this unit.
    /// A pipeline runs a unit again, round after round up to its
    /// [`max_rounds`](crate::Pipeline::max_rounds), until the unit leaves the
    /// module alone and nothing else changes it; the default sets no lower
    /// limit. Return `1` for a unit that must not see its own output again.
    fn max_runs(&self) -> u32 {
        u32::MAX
    }
}
