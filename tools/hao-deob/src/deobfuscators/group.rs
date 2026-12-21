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

use hao::dotnet::entries::TypeDef;
use hao::Module;

use crate::deobfuscators::generic::{
    Cflow, Cleanup, DeadCode, Inline, Mba, ProxyInline, PruneLocals, StringDecrypt,
    StringDecryptTrusting, Unflatten, Unpack,
};
use crate::deobfuscators::Deobfuscator;
use crate::engine::blocks::{method_arg_types, Blocks, FIXPOINT_ROUND_LIMIT};
use crate::pipeline::{NoProgress, Progress, ProgressEvent};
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
            round |= simplify_methods_reporting(module, &self.members, progress);
            any |= round;
            if !round {
                return Ok(any);
            }
        }
        if self.max_rounds > 1 {
            progress.event(&round_limit_event(
                format!(
                    "{}: still changing after {} rounds",
                    self.name, self.max_rounds
                ),
                self.name.clone(),
            ));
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
    simplify_methods_reporting(module, passes, &mut NoProgress)
}

/// [`simplify_methods_over`], reporting to `progress` each method whose block
/// fixpoint (or a fixpoint inside a pass) stopped at
/// [`FIXPOINT_ROUND_LIMIT`] rather than settling, as a
/// [`ProgressEvent::Custom`] of kind [`ROUND_LIMIT_EVENT`] carrying the method
/// name.
pub fn simplify_methods_reporting(
    module: &Module,
    passes: &[Box<dyn Deobfuscator>],
    progress: &mut dyn Progress,
) -> bool {
    let mut any = false;
    for method in module.all_methods() {
        let arg_types = method_arg_types(&method.get());
        let mut limits_hit: Vec<&'static str> = Vec::new();
        let changed = method
            .edit_body(|body| {
                // A body the block graph can't represent is left as it is.
                let Ok(blocks) = Blocks::from_body(body) else {
                    return false;
                };
                let mut blocks = blocks.with_arg_types(arg_types);
                let mut changed = false;
                let mut rounds = 0;
                loop {
                    if rounds == FIXPOINT_ROUND_LIMIT {
                        blocks.note_round_limit("block fixpoint");
                        break;
                    }
                    rounds += 1;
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
                limits_hit = blocks.round_limits_hit().to_vec();
                changed
            })
            .unwrap_or(false);
        if !limits_hit.is_empty() {
            let name = method_name(&method);
            progress.event(&round_limit_event(
                format!(
                    "{name}: {} stopped at the round limit",
                    limits_hit.join(", ")
                ),
                name,
            ));
        }
        any |= changed;
    }
    any
}

/// The [`ProgressEvent::Custom`] kind reported when a fixpoint stops at its
/// round limit instead of settling: a method's block fixpoint (see
/// [`FIXPOINT_ROUND_LIMIT`]), a [`Group`]'s rounds, or the pipeline's. The
/// event's value names what stopped.
pub const ROUND_LIMIT_EVENT: &str = "round-limit";

/// A [`ROUND_LIMIT_EVENT`] event.
pub(crate) fn round_limit_event(description: String, what: String) -> ProgressEvent {
    ProgressEvent::custom(ROUND_LIMIT_EVENT, description, what)
}

/// `Namespace.Type::Method`, for reports.
fn method_name(method: &hao::dotnet::entries::Entry<hao::dotnet::entries::Method>) -> String {
    let method = method.get();
    match method.declaring_type.upgrade() {
        Some(owner) => {
            let owner = owner.get();
            if owner.namespace.is_empty() {
                format!("{}::{}", owner.name, method.name)
            } else {
                format!("{}.{}::{}", owner.namespace, owner.name, method.name)
            }
        }
        None => method.name.clone(),
    }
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
    generic_engine_from(Group::new("generic").with(Unpack).with(StringDecrypt))
}

/// [`generic_engine`] for a protector whose injected scaffolding types
/// `protector_type` recognises: string decryption folds their statics even
/// when public ([`StringDecryptTrusting`]).
pub fn generic_engine_trusting(protector_type: fn(&TypeDef) -> bool) -> Group {
    generic_engine_from(
        Group::new("generic")
            .with(Unpack)
            .with(StringDecryptTrusting { protector_type }),
    )
}

fn generic_engine_from(mut group: Group) -> Group {
    for leaf in default_block_leaves() {
        group = group.with_boxed(leaf);
    }
    group
        .with(ProxyInline)
        .with(DeadCode)
        .max_rounds(DEFAULT_MAX_ROUNDS)
}
