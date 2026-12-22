//! Composing deobfuscators: the [`Group`] combinator.
//!
//! A [`Group`] is itself a [`Deobfuscator`], so groups nest. It holds an ordered
//! list of members, one per name, and runs them to a fixpoint. Each round has
//! two phases:
//!
//! 1. **module phase** — every member's whole-module hook
//!    ([`deobfuscate`](Deobfuscator::deobfuscate)), in order, detect-gated;
//! 2. **block phase** — one shared per-method [`Blocks`](crate::engine::blocks::Blocks) fixpoint over every
//!    member's block hook ([`deobfuscate_block`](Deobfuscator::deobfuscate_block)),
//!    so block-scoped members never rebuild the graph themselves and a module-only
//!    member simply no-ops it.
//!
//! A member that implements *both* hooks (analyze the module, then rewrite each
//! method's blocks) is driven by both phases from a single registration — its
//! module hook takes `&mut self` and stashes the analysis in the member's own
//! fields, which the block hook then reads. A round revisits only the methods
//! whose block hooks could now change something (see
//! [`BlockInputs`]). The whole list repeats until a round
//! changes nothing (bounded by [`max_rounds`](Group::max_rounds)), so one member's
//! work (unflattening, decryption) can unlock another's (MBA folding).

use std::collections::HashSet;
use std::rc::Rc;

use hao::dotnet::entries::TypeDef;
use hao::Module;

use crate::deobfuscators::generic::{
    Cflow, Cleanup, DeadCode, Inline, Mba, ProxyInline, PruneLocals, StringDecrypt,
    StringDecryptTrusting, Unflatten, Unpack,
};
use crate::deobfuscators::simplify::{run_hooks, MethodSimplifier};
use crate::deobfuscators::{BlockInputs, Deobfuscator, RunOptions};
use crate::engine::body_versions::BodyVersions;
use crate::pipeline::{NoProgress, Progress, ProgressEvent};
use crate::Result;

/// The default ceiling on the rounds of a [`Pipeline`](crate::Pipeline) and
/// of the [`generic_engine`]: enough for one deobfuscator's output to unlock
/// another's, while a hostile or oscillating input still halts.
pub const DEFAULT_MAX_ROUNDS: u32 = 8;

/// The [`ProgressEvent::Custom`] kind a [`Group`] reports, once, for each
/// member it was given under a name another member already had. The event's
/// value is that name.
pub const DUPLICATE_MEMBER_EVENT: &str = "duplicate-member";

/// An ordered list of deobfuscators, one per name, run to a fixpoint.
///
/// A `Group` is itself a [`Deobfuscator`], so groups nest. A member is
/// identified by its [`name`](Deobfuscator::name): [`with`](Group::with) keeps
/// the first member of a name and leaves out a later one, so sharing the
/// generic set between protectors never runs a step twice. What was left out
/// is listed by [`duplicate_members`](Group::duplicate_members) and reported
/// as a [`DUPLICATE_MEMBER_EVENT`] when the group runs.
///
/// ```
/// use hao_deob::deobfuscators::generic::{Cleanup, Mba};
/// use hao_deob::Group;
///
/// let group = Group::new("arithmetic").with(Mba).with(Cleanup).with(Mba);
/// assert_eq!(group.member_names().collect::<Vec<_>>(), ["mba", "cleanup"]);
/// assert_eq!(group.duplicate_members(), ["mba"]);
/// ```
pub struct Group {
    name: String,
    /// The members: the simplifier runs their block hooks, the group their
    /// module hooks.
    simplifier: MethodSimplifier,
    duplicates: Vec<String>,
    duplicates_reported: bool,
    max_rounds: u32,
}

impl Group {
    /// An empty group with the given name and a single run (`max_rounds = 1`).
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            simplifier: MethodSimplifier::new(Vec::new()),
            duplicates: Vec::new(),
            duplicates_reported: false,
            max_rounds: 1,
        }
    }

    /// Sets the re-run ceiling (`0` is treated as `1`).
    pub fn max_rounds(mut self, rounds: u32) -> Self {
        self.max_rounds = rounds.max(1);
        self
    }

    /// Appends a member. One whose [`name`](Deobfuscator::name) a member
    /// already has is left out and noted in
    /// [`duplicate_members`](Self::duplicate_members). Chainable.
    pub fn with(self, member: impl Deobfuscator + 'static) -> Self {
        self.with_boxed(Box::new(member))
    }

    /// Like [`with`](Self::with), for an already-boxed member.
    pub fn with_boxed(mut self, member: Box<dyn Deobfuscator>) -> Self {
        if self.member_names().any(|name| name == member.name()) {
            self.duplicates.push(member.name().to_owned());
        } else {
            self.simplifier.push_hook(member);
        }
        self
    }

    /// The member names, in run order.
    pub fn member_names(&self) -> impl Iterator<Item = &str> {
        self.simplifier.hooks().iter().map(|member| member.name())
    }

    /// The names of the members left out because an earlier member had the
    /// same name, in the order they were given.
    pub fn duplicate_members(&self) -> &[String] {
        &self.duplicates
    }
}

impl Deobfuscator for Group {
    fn name(&self) -> &str {
        &self.name
    }

    fn deobfuscate(&mut self, module: &mut Module, progress: &mut dyn Progress) -> Result<bool> {
        self.deobfuscate_with_options(module, &RunOptions::default(), progress)
    }

    fn deobfuscate_with_options(
        &mut self,
        module: &mut Module,
        options: &RunOptions,
        progress: &mut dyn Progress,
    ) -> Result<bool> {
        if !self.duplicates_reported {
            self.duplicates_reported = true;
            for duplicate in &self.duplicates {
                progress.event(&ProgressEvent::custom(
                    DUPLICATE_MEMBER_EVENT,
                    format!(
                        "{}: a second member named {duplicate} was left out",
                        self.name
                    ),
                    duplicate.as_str(),
                ));
            }
        }
        // Whatever settled in an earlier run settled in a module that the
        // caller may have changed since.
        self.simplifier.module_changed();
        let mut any = false;
        for _ in 0..self.max_rounds {
            let mut round = false;
            // Module phase: each member's whole-module hook, in order, detect-gated.
            for member in self.simplifier.hooks_mut() {
                if member.detect(module).is_detected() {
                    round |= member.deobfuscate_with_options(module, options, progress)?;
                }
            }
            if round {
                self.simplifier.module_changed();
            }
            // Block phase: one shared per-method block fixpoint over every member's
            // block hook (a module-only member no-ops it), over the methods that
            // may still change.
            round |= self.simplifier.run(module, progress);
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

    /// A group works through its module hook alone.
    fn block_inputs(&self) -> BlockInputs {
        BlockInputs::Blocks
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
pub fn simplify_methods_over(module: &mut Module, passes: &[Box<dyn Deobfuscator>]) -> bool {
    simplify_methods_reporting(module, passes, &mut NoProgress)
}

/// [`simplify_methods_over`], reporting to `progress` each method whose block
/// fixpoint (or a fixpoint inside a pass) stopped at
/// [`FIXPOINT_ROUND_LIMIT`](crate::engine::blocks::FIXPOINT_ROUND_LIMIT) rather than settling, as a
/// [`ProgressEvent::Custom`] of kind [`ROUND_LIMIT_EVENT`] carrying the method
/// name.
pub fn simplify_methods_reporting(
    module: &mut Module,
    passes: &[Box<dyn Deobfuscator>],
    progress: &mut dyn Progress,
) -> bool {
    run_hooks(
        passes,
        &mut HashSet::new(),
        &Rc::new(BodyVersions::new()),
        module,
        progress,
    )
}

/// The [`ProgressEvent::Custom`] kind reported when a fixpoint stops at its
/// round limit instead of settling: a method's block fixpoint (see
/// [`FIXPOINT_ROUND_LIMIT`](crate::engine::blocks::FIXPOINT_ROUND_LIMIT)), a [`Group`]'s rounds, or the pipeline's. The
/// event's value names what stopped.
pub const ROUND_LIMIT_EVENT: &str = "round-limit";

/// A [`ROUND_LIMIT_EVENT`] event.
pub(crate) fn round_limit_event(description: String, what: String) -> ProgressEvent {
    ProgressEvent::custom(ROUND_LIMIT_EVENT, description, what)
}

/// Runs the default block cleanup ([`default_block_leaves`]) over every method body
/// to a fixpoint; returns whether any method changed. The convenience behind the
/// `Pipeline`'s per-round cleanup and the public
/// [`simplify_methods`] entry point.
pub fn simplify_methods(module: &mut Module) -> bool {
    simplify_methods_over(module, &default_block_leaves())
}

/// The protector-agnostic leaves, freshly boxed, in the order the
/// [`generic_engine`] runs them: `unpack`, `string-decrypt`, the block-cleanup
/// set ([`default_block_leaves`]), `proxy-inline` and `deadcode`. Each is a
/// [`Deobfuscator`] of its own, for a [`Group`] of a caller's choosing.
///
/// ```
/// let names: Vec<String> = hao_deob::generic_leaves()
///     .iter()
///     .map(|leaf| leaf.name().to_owned())
///     .collect();
/// assert_eq!(names.first().map(String::as_str), Some("unpack"));
/// assert_eq!(names.last().map(String::as_str), Some("deadcode"));
/// ```
pub fn generic_leaves() -> Vec<Box<dyn Deobfuscator>> {
    generic_leaves_decrypting_with(Box::new(StringDecrypt))
}

fn generic_leaves_decrypting_with(
    string_decrypter: Box<dyn Deobfuscator>,
) -> Vec<Box<dyn Deobfuscator>> {
    let mut leaves: Vec<Box<dyn Deobfuscator>> = vec![Box::new(Unpack::new()), string_decrypter];
    leaves.extend(default_block_leaves());
    leaves.push(Box::new(ProxyInline));
    leaves.push(Box::new(DeadCode));
    leaves
}

/// The protector-agnostic undo sequence every built-in protector shares, as a
/// [`Group`] of the [`generic_leaves`]: unpack → decrypt strings → the
/// block-cleanup fixpoint ([`default_block_leaves`]) → inline proxies → drop
/// dead types, repeated to a fixpoint (at most [`DEFAULT_MAX_ROUNDS`] rounds).
/// Each member no-ops when its target construct is absent, so the sequence is
/// safe on any module.
///
/// VM devirtualization is *not* a member: the
/// [`VmDevirt`](crate::deobfuscators::generic::VmDevirt) built-in recognizes a VM
/// interpreter structurally and detects/cleans up on its own, so it runs as a
/// stand-alone pipeline built-in (even on a module no protector claims) rather
/// than inside this per-protector engine.
///
/// ```
/// use hao::prelude::*;
/// use hao_deob::{generic_engine, Deobfuscator, NoProgress};
///
/// fn main() -> Result<(), hao_deob::Error> {
///     let mut module = Module::new("App", ModuleKind::Dll, TargetRuntime::NetCore(9));
///     let changed = generic_engine().deobfuscate(&mut module, &mut NoProgress)?;
///     assert!(!changed, "nothing to undo in an empty module");
///     Ok(())
/// }
/// ```
pub fn generic_engine() -> Group {
    generic_engine_of(generic_leaves())
}

/// [`generic_engine`] for a protector whose injected scaffolding types
/// `protector_type` recognises: string decryption folds their statics even
/// when public ([`StringDecryptTrusting`], in place of [`StringDecrypt`]).
///
/// ```
/// use hao_deob::engine::scaffolding::is_static_holder;
/// use hao_deob::generic_engine_trusting;
///
/// let engine = generic_engine_trusting(is_static_holder);
/// assert!(engine.member_names().any(|name| name == "string-decrypt-trusting"));
/// ```
pub fn generic_engine_trusting(protector_type: fn(&TypeDef) -> bool) -> Group {
    generic_engine_of(generic_leaves_decrypting_with(Box::new(
        StringDecryptTrusting { protector_type },
    )))
}

fn generic_engine_of(leaves: Vec<Box<dyn Deobfuscator>>) -> Group {
    leaves
        .into_iter()
        .fold(Group::new("generic"), Group::with_boxed)
        .max_rounds(DEFAULT_MAX_ROUNDS)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deobfuscators::generic::{Cleanup, Mba};
    use hao::prelude::{ModuleKind, TargetRuntime};

    #[test]
    fn a_second_member_of_a_name_is_left_out_and_reported_once() {
        let mut group = Group::new("pair").with(Mba).with(Cleanup).with(Mba);
        assert_eq!(group.member_names().collect::<Vec<_>>(), ["mba", "cleanup"]);
        assert_eq!(group.duplicate_members(), ["mba"]);

        let mut module = Module::new("T", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let mut reported = Vec::new();
        for _ in 0..2 {
            group
                .deobfuscate(&mut module, &mut |event: &ProgressEvent| {
                    if let ProgressEvent::Custom { kind, value, .. } = event {
                        reported.push((kind.clone(), value.to_string()));
                    }
                })
                .unwrap();
        }
        assert_eq!(
            reported,
            [(DUPLICATE_MEMBER_EVENT.to_owned(), "mba".to_owned())]
        );
    }

    #[test]
    fn the_generic_engines_differ_only_in_the_string_decrypter() {
        let names =
            |group: &Group| -> Vec<String> { group.member_names().map(str::to_owned).collect() };
        let plain = names(&generic_engine());
        let trusting = names(&generic_engine_trusting(|_| false));
        assert_eq!(plain.len(), trusting.len());
        assert!(generic_engine().duplicate_members().is_empty());
        let differing: Vec<_> = plain
            .iter()
            .zip(&trusting)
            .filter(|(a, b)| a != b)
            .collect();
        assert_eq!(
            differing,
            [(
                &"string-decrypt".to_owned(),
                &"string-decrypt-trusting".to_owned()
            )]
        );
    }
}
