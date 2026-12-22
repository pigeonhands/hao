//! Running every `.cctor` once against the shared static store, and tracking
//! which ones ran to completion.

use std::cell::Cell;
use std::collections::HashSet;

use hao::dotnet::entries::{Entry, Field, Method, TypeDef};
use hao::dotnet::il::OpCode;

use crate::engine::interp::{self, Host, ResourceProvider, RunCache, StaticStore, VmOptions};
use crate::engine::module_host::ModuleIntrinsics;
use crate::prelude::*;
use hao_vm::debug::{DebugAction, DebugHook, Frame};
use hao_vm::Purity;

/// Runs every static constructor (`.cctor`) once against the shared static
/// store: this is what fills a protector's constant buffers and pools.
///
/// As the CLR does, a type is initialized at most once, on first use: the
/// runs initialize types lazily ([`VmOptions::init_types`]), so a `.cctor`
/// reading another type's static runs that type's `.cctor` first, wherever it
/// sits in metadata order; a `.cctor` already run that way isn't run again.
/// Running one twice against the same store would be wrong for any that isn't
/// idempotent (`Counter += 1`, an in-place decrypt of a buffer).
///
/// The runs are strictly pure ([`Purity::Strict`]): a `.cctor` that reads the
/// environment (`Cpus = Environment.ProcessorCount`) or reaches an unmodeled
/// call stops there.
///
/// Returns the types whose `.cctor` did **not** run to completion (stopped on
/// an unknown branch, an unsupported op, an impure call, or a throw), with
/// their static fields plus the fields such a `.cctor` writes: their values
/// in the store are not sound constants, and the caller never folds them.
#[allow(clippy::mutable_key_type)] // Entry hashes by pointer identity; see `decrypt`.
pub(super) fn run_initializers(
    module: &Module,
    methods: &[Entry<Method>],
    statics: &mut StaticStore,
    run_cache: &mut RunCache,
    resources: &dyn ResourceProvider,
) -> Incomplete {
    let cctors: Vec<&Entry<Method>> = methods.iter().filter(|m| m.get().is_cctor()).collect();
    let intrinsics = ModuleIntrinsics::new(resources);
    let mut incomplete = Incomplete::default();
    let mut taint = |owner: &Entry<TypeDef>, cctor: &Entry<Method>| {
        incomplete.types.insert(owner.clone());
        let incomplete = &mut incomplete.fields;
        incomplete.extend(owner.get().fields.iter().cloned());
        if let Some(body) = cctor.get().body.as_ref() {
            for insn in &body.instructions {
                if insn.opcode == OpCode::Stsfld {
                    if let Operand::Token(token) = &insn.operand {
                        incomplete.extend(token.resolve_field(module));
                    }
                }
            }
        }
    };

    for cctor in &cctors {
        let Some(owner) = cctor.get().declaring_type.upgrade() else {
            continue;
        };
        if statics.is_initialized(&owner) {
            continue; // already run, as another `.cctor`'s dependency
        }
        statics.mark_initialized(&owner);
        let completion = CctorCompletion::default();
        let opts = VmOptions {
            host: Host {
                intrinsics: &intrinsics,
                debug: Some(&completion),
                ..Host::default()
            },
            purity: Purity::Strict,
            init_types: true,
            ..VmOptions::default()
        };
        interp::Run::method(cctor)
            .statics(statics)
            .caches(run_cache)
            .options(opts)
            .value();
        if !completion.completed.get() {
            taint(&owner, cctor);
        }
    }
    // A `.cctor` run as a dependency records its own failure in the store.
    for cctor in &cctors {
        if let Some(owner) = cctor.get().declaring_type.upgrade() {
            if statics.initializer_failed_in(&owner, &[]) {
                taint(&owner, cctor);
            }
        }
    }
    incomplete
}

/// What the initializers that didn't complete left unsettled.
#[derive(Default)]
pub(super) struct Incomplete {
    /// The types whose `.cctor` stopped partway.
    pub(super) types: HashSet<Entry<TypeDef>>,
    /// Their static fields, and those their `.cctor`s write.
    pub(super) fields: HashSet<Entry<Field>>,
}

/// A [`DebugHook`] that records whether the run reached a `ret` in its top frame
/// (`depth == 0`) — i.e. the `.cctor` ran to completion rather than bailing
/// partway. The interpreter calls [`step`](DebugHook::step) with each instruction
/// *before* it executes, so seeing a depth-0 `ret` means it is about to return
/// cleanly. (The `.cctor` is the only depth-0 frame; its in-module calls, and
/// the `.cctor`s of the types it initializes, run deeper.)
#[derive(Default)]
struct CctorCompletion {
    completed: Cell<bool>,
}

impl DebugHook for CctorCompletion {
    fn step(&self, frame: &mut Frame<'_>) -> DebugAction {
        if frame.depth == 0 && frame.body.instructions[frame.pc].opcode == OpCode::Ret {
            self.completed.set(true);
        }
        DebugAction::Continue
    }
}
