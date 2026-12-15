//! First-class, selectable engine passes.
//!
//! Each protector-agnostic transform in the engine ([`inline`](crate::engine::inline),
//! [`mba`](crate::engine::simplify_expr), [`cflow`](crate::engine::cflow),
//! [`cleanup`](crate::engine::cleanup), [`locals`](crate::engine::locals)) is
//! exposed here as a [`Pass`] — a named `&mut Blocks -> bool` step. A
//! [`Pipeline`](crate::Pipeline) holds an ordered, selectable list of them
//! (defaulting to [`engine_passes`]), so a caller can run a subset without
//! losing the fixpoint loop's power.
//!
//! The [`Pass::in_fixpoint`] flag keeps the load-bearing structure of
//! [`simplify_methods`](crate::simplify_methods): the value/control-flow passes
//! iterate together to a fixpoint (inlining exposes constants the MBA and
//! control-flow passes fold, whose dead code the cleanup removes, which can
//! expose more), and only then do the finalizing passes (local pruning) run
//! once — pruning a local mid-fixpoint would discard scratch a later inline
//! still needs.

use crate::engine::blocks::Blocks;
use crate::engine::{cflow, cleanup, inline, locals, simplify_expr};

/// One selectable engine transform over a method's [`Blocks`].
///
/// `run` returns whether it changed anything — the signal that drives both the
/// per-method fixpoint loop and (via [`Pipeline`](crate::Pipeline)) the capped
/// pipeline re-run.
pub trait Pass {
    /// A short, stable identifier used for selection (e.g. `"cflow"`).
    fn name(&self) -> &str;

    /// Applies the pass to `blocks` in place; returns `true` if it changed them.
    fn run(&self, blocks: &mut Blocks) -> bool;

    /// Whether this pass iterates in the value/control-flow fixpoint loop
    /// (`true`, the default) or runs once *after* it settles (`false` — e.g.
    /// local pruning, which must see the final set of referenced locals).
    fn in_fixpoint(&self) -> bool {
        true
    }
}

/// Pure-call inlining ([`inline::inline_calls`]).
#[derive(Default)]
pub struct Inline {
    resolver: inline::PureMethodResolver,
}

impl Pass for Inline {
    fn name(&self) -> &str {
        "inline"
    }
    fn run(&self, blocks: &mut Blocks) -> bool {
        inline::inline_calls(blocks, &self.resolver)
    }
}

/// Arithmetic / MBA simplification: the symbolic normalizer
/// ([`simplify_expr::simplify`]).
#[derive(Default)]
pub struct Mba;

impl Pass for Mba {
    fn name(&self) -> &str {
        "mba"
    }
    fn run(&self, blocks: &mut Blocks) -> bool {
        simplify_expr::simplify(blocks)
    }
}

/// Control-flow simplification ([`cflow::simplify`]).
#[derive(Default)]
pub struct Cflow;

impl Pass for Cflow {
    fn name(&self) -> &str {
        "cflow"
    }
    fn run(&self, blocks: &mut Blocks) -> bool {
        cflow::simplify(blocks)
    }
}

/// Peephole cleanup ([`cleanup::cleanup`]).
#[derive(Default)]
pub struct Cleanup;

impl Pass for Cleanup {
    fn name(&self) -> &str {
        "cleanup"
    }
    fn run(&self, blocks: &mut Blocks) -> bool {
        cleanup::cleanup(blocks)
    }
}

/// Unreferenced-local pruning ([`locals::prune_locals`]) — a finalizing pass
/// ([`in_fixpoint`](Pass::in_fixpoint) is `false`).
#[derive(Default)]
pub struct PruneLocals;

impl Pass for PruneLocals {
    fn name(&self) -> &str {
        "prune-locals"
    }
    fn run(&self, blocks: &mut Blocks) -> bool {
        locals::prune_locals(blocks)
    }
    fn in_fixpoint(&self) -> bool {
        false
    }
}

/// The default engine pass set, in run order: the value/control-flow fixpoint
/// (`inline`, `mba`, `cflow`, `cleanup`) then the finalizing `prune-locals`.
/// Parallels [`builtins`](crate::builtins) for the [`Deobfuscator`](crate::Deobfuscator)
/// layer. A [`Pipeline`](crate::Pipeline) starts from this and can subset it.
pub fn engine_passes() -> Vec<Box<dyn Pass>> {
    vec![
        Box::new(Inline::default()),
        Box::new(Mba),
        Box::new(Cflow),
        Box::new(Cleanup),
        Box::new(PruneLocals),
    ]
}
