//! Composing deobfuscators: the [`Group`] combinator.
//!
//! A [`Group`] is itself a [`Deobfuscator`], so groups nest. It holds an ordered,
//! deduped list of members and runs them to a fixpoint. Each round has two phases:
//!
//! 1. **module phase** — every member's whole-module hook
//!    ([`deobfuscate`](Deobfuscator::deobfuscate)), in order, detect-gated;
//! 2. **block phase** — one shared per-method [`Blocks`] fixpoint over every
//!    member's block hook ([`deobfuscate_block`](Deobfuscator::deobfuscate_block)),
//!    so block-scoped members never rebuild the graph themselves and a module-only
//!    member simply no-ops it.
//!
//! A member that implements *both* hooks (analyze the module, then rewrite each
//! method's blocks) is driven by both phases from a single registration — its
//! module hook takes `&mut self` and stashes the analysis in the member's own
//! fields, which the block hook then reads. The whole list repeats until a round
//! changes nothing (bounded by [`max_rounds`](Group::max_rounds)), so one member's
//! work (unflattening, decryption) can unlock another's (MBA folding).

use hao::Module;

use crate::deobfuscators::generic::{
    Cflow, Cleanup, DeadCode, Inline, Mba, ProxyInline, PruneLocals, StringDecrypt, Unflatten,
    Unpack,
};
use crate::deobfuscators::Deobfuscator;
use crate::engine::blocks::{method_arg_types, Blocks};
use crate::pipeline::Progress;
use crate::Result;

/// The default re-run ceiling for a [`Group`]: enough rounds for one member's
/// output to unlock another's, while a hostile/oscillating input still halts.
pub const DEFAULT_MAX_ROUNDS: u32 = 8;

/// An ordered, deduped list of deobfuscators, run to a fixpoint.
///
/// A `Group` is itself a [`Deobfuscator`], so groups nest. [`with`](Group::with)
/// dedups by [`name`](Deobfuscator::name) — adding a member whose name is already
/// present is a no-op, so sharing the generic set between protectors never
/// double-registers a step.
pub struct Group {
    name: String,
    members: Vec<Box<dyn Deobfuscator>>,
    max_rounds: u32,
}

impl Group {
    /// An empty group with the given name and a single run (`max_rounds = 1`).
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            members: Vec::new(),
            max_rounds: 1,
        }
    }

    /// Sets the re-run ceiling (`0` is treated as `1`).
    pub fn max_rounds(mut self, rounds: u32) -> Self {
        self.max_rounds = rounds.max(1);
        self
    }

    /// Appends a member, unless one with the same [`name`](Deobfuscator::name) is
    /// already present (then it is a no-op). Chainable.
    pub fn with(self, member: impl Deobfuscator + 'static) -> Self {
        self.with_boxed(Box::new(member))
    }

    /// Like [`with`](Self::with), for an already-boxed member.
    pub fn with_boxed(mut self, member: Box<dyn Deobfuscator>) -> Self {
        if !self.members.iter().any(|m| m.name() == member.name()) {
            self.members.push(member);
        }
        self
    }

    /// The member names, in run order.
    pub fn member_names(&self) -> impl Iterator<Item = &str> {
        self.members.iter().map(|m| m.name())
    }
}

impl Deobfuscator for Group {
    fn name(&self) -> &str {
        &self.name
    }

    fn deobfuscate(&mut self, module: &mut Module, progress: &mut dyn Progress) -> Result<bool> {
        let mut any = false;
        for _ in 0..self.max_rounds {
            let mut round = false;
            // Module phase: each member's whole-module hook, in order, detect-gated.
            for member in self.members.iter_mut() {
                if member.detect(module).is_detected() {
                    round |= member.deobfuscate(module, progress)?;
                }
            }
            // Block phase: one shared per-method block fixpoint over every member's
            // block hook (a module-only member no-ops it).
            round |= simplify_methods_over(module, &self.members);
            any |= round;
            if !round {
                break;
            }
        }
        Ok(any)
    }
}

/// The default per-method block-cleanup leaves, in run order: the fixpoint set
/// (`inline → mba → unflatten → cflow → cleanup`) then the finalizing
/// `prune-locals`. Shared by [`simplify_methods`] and [`generic_engine`] so the
/// order is defined in exactly one place.
pub fn default_block_leaves() -> Vec<Box<dyn Deobfuscator>> {
    vec![
        Box::new(Inline::default()),
        Box::new(Mba),
        Box::new(Unflatten),
        Box::new(Cflow),
        Box::new(Cleanup),
        Box::new(PruneLocals),
    ]
}

/// Runs a set of deobfuscators' block hooks over every method body to a fixpoint;
/// returns whether any method changed. A method is rewritten only when something
/// actually changed, so methods we do not improve keep their exact original IL.
///
/// Members whose [`in_fixpoint`](Deobfuscator::in_fixpoint) is set iterate together
/// until none changes anything (inlining exposes constants MBA folds, whose dead
/// code cleanup removes, which can expose more); the rest run once after it
/// settles. A member with no block hook contributes a no-op.
pub fn simplify_methods_over(module: &Module, passes: &[Box<dyn Deobfuscator>]) -> bool {
    let mut any = false;
    for method in module.all_methods() {
        let arg_types = method_arg_types(&method.get());
        let changed = method
            .edit_body(|body| {
                let mut blocks = Blocks::from_body(body).with_arg_types(arg_types);
                let mut changed = false;
                loop {
                    let mut round = false;
                    for pass in passes.iter().filter(|p| p.in_fixpoint()) {
                        round |= pass.deobfuscate_block(&mut blocks);
                    }
                    if round {
                        changed = true;
                    } else {
                        break;
                    }
                }
                for pass in passes.iter().filter(|p| !p.in_fixpoint()) {
                    changed |= pass.deobfuscate_block(&mut blocks);
                }
                if changed {
                    *body = blocks.to_body();
                }
                changed
            })
            .unwrap_or(false);
        any |= changed;
    }
    any
}

/// Runs the default block cleanup ([`default_block_leaves`]) over every method body
/// to a fixpoint; returns whether any method changed. The convenience behind the
/// `Pipeline`'s per-round cleanup and the public
/// [`simplify_methods`](crate::simplify_methods) entry point.
pub fn simplify_methods(module: &Module) -> bool {
    simplify_methods_over(module, &default_block_leaves())
}

/// The protector-agnostic undo sequence every built-in protector shares, as a
/// [`Group`]: unpack → decrypt strings → the block-cleanup fixpoint
/// ([`default_block_leaves`]) → inline proxies → drop dead types, repeated to a
/// fixpoint. Each member no-ops when its target construct is absent, so the
/// sequence is safe on any module.
///
/// VM devirtualization is *not* a member: the
/// [`VmDevirt`](crate::deobfuscators::generic::VmDevirt) built-in recognizes a VM
/// interpreter structurally and detects/cleans up on its own, so it runs as a
/// stand-alone pipeline built-in (even on a module no protector claims) rather
/// than inside this per-protector engine.
pub fn generic_engine() -> Group {
    let mut group = Group::new("generic").with(Unpack).with(StringDecrypt);
    for leaf in default_block_leaves() {
        group = group.with_boxed(leaf);
    }
    group
        .with(ProxyInline)
        .with(DeadCode)
        .max_rounds(DEFAULT_MAX_ROUNDS)
}
