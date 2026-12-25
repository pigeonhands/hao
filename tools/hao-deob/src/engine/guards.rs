//! Removing the checks a protector plants in the module initializer.
//!
//! A protector guards a module by making `<Module>::.cctor` run its checks
//! before any other code: is a debugger attached, was the file changed, can
//! the image be dumped. A deobfuscated image fails such a check (its bytes are
//! not the ones the check was computed over), so the checks have to go.
//!
//! Nothing here is keyed on a name. A check is recognised by what it is:
//!
//! - a **guard call**: `call void T::M()` where `T` is a
//!   [static holder](crate::engine::scaffolding::is_static_holder) that the
//!   rest of the module doesn't reference and that references no other type
//!   of the module, and whose code can end the process (`Environment.Exit`,
//!   `Environment.FailFast`) or reaches into it through a P/Invoke. Removing
//!   the call changes nothing the module's own code can observe;
//! - the **debugger exit**: a block ending `call Debugger.IsAttached;
//!   brfalse L` whose other edge only runs `ldc.i4 n; call Environment.Exit`.
//!
//! A module initializer that sets up state the program uses is neither: its
//! type is referenced by the code that uses the state.

use std::collections::HashSet;

use hao::dotnet::entries::{Entry, Method, TypeDef};
use hao::dotnet::il::{FlowControl, Instruction, MemberToken, OpCode, Operand};
use hao::dotnet::md::streams::tables_stream::MethodFlags;
use hao::dotnet::signature::TypeSig;
use hao::prelude::well_known::{DebuggerMethod, EnvironmentMethod, WellKnownMethod};
use hao::Module;

use crate::engine::blocks::{BlockId, Blocks};
use crate::engine::proxies::forwarders::is_empty_forwarder;
use crate::engine::scaffolding::is_static_holder;

/// What [`strip_module_initializer_guards`] removed.
#[derive(Debug, Default)]
#[non_exhaustive]
pub struct StrippedGuards {
    /// How many guard calls and debugger exits were removed.
    pub checks: usize,
    /// The types the removed guard calls ran: nothing references them any
    /// more.
    pub guard_types: Vec<Entry<TypeDef>>,
    /// Whether the module initializer was left empty and removed with them.
    pub removed_initializer: bool,
}

/// Whether the module initializer of `module` runs a guard call or a
/// debugger exit (see the module docs): what
/// [`strip_module_initializer_guards`] would remove.
///
/// ```
/// use hao::prelude::*;
/// use hao_deob::engine::guards::has_module_initializer_guards;
///
/// let module = Module::new("App", ModuleKind::Dll, TargetRuntime::NetCore(9));
/// assert!(!has_module_initializer_guards(&module));
/// ```
#[allow(clippy::mutable_key_type)] // `Entry` keys hash/compare by pointer identity.
pub fn has_module_initializer_guards(module: &Module) -> bool {
    let Some(global) = module.global_type() else {
        return false;
    };
    let Some(initializer) = global
        .get()
        .methods
        .iter()
        .find(|m| m.get().is_cctor())
        .cloned()
    else {
        return false;
    };
    let guard_types = guard_types(module, &global, &initializer);
    let initializer = initializer.get();
    let Some(body) = initializer.body.as_ref() else {
        return false;
    };
    if body
        .instructions
        .iter()
        .any(|insn| guard_called(insn, &guard_types).is_some())
    {
        return true;
    }
    Blocks::from_body(body).is_ok_and(|blocks| {
        blocks
            .block_ids()
            .into_iter()
            .any(|id| debugger_exit(&blocks, id).is_some())
    })
}

/// Removes the guard calls and debugger exits (see the module docs) from the
/// module initializer of `module`, and the initializer itself if that leaves
/// it empty. The guard types are left in place for the caller to remove.
#[allow(clippy::mutable_key_type)] // `Entry` keys hash/compare by pointer identity.
pub fn strip_module_initializer_guards(module: &mut Module) -> StrippedGuards {
    let mut stripped = StrippedGuards::default();
    let Some(global) = module.global_type() else {
        return stripped;
    };
    let Some(initializer) = global
        .get()
        .methods
        .iter()
        .find(|m| m.get().is_cctor())
        .cloned()
    else {
        return stripped;
    };
    let guard_types = guard_types(module, &global, &initializer);

    let mut emptied = false;
    initializer.edit_body(|body| {
        let Ok(mut blocks) = Blocks::from_body(body) else {
            return;
        };
        let mut removed: HashSet<Entry<TypeDef>> = HashSet::new();
        for id in blocks.block_ids() {
            let block = blocks.block_mut(id);
            let mut kept = Vec::with_capacity(block.instructions.len());
            let mut prefixed = false;
            for insn in block.instructions.drain(..) {
                match guard_called(&insn, &guard_types) {
                    Some(guard_type) if !prefixed => {
                        removed.insert(guard_type);
                        stripped.checks += 1;
                    }
                    Some(_) | None => {
                        prefixed = insn.opcode.flow_control() == FlowControl::Meta;
                        kept.push(insn);
                    }
                }
            }
            block.instructions = kept;
        }
        for id in blocks.block_ids() {
            if let Some(continues_at) = debugger_exit(&blocks, id) {
                let block = blocks.block_mut(id);
                let length = block.instructions.len();
                block.instructions.truncate(length - 2);
                blocks.set_targets(id, Vec::new());
                blocks.set_fall_through(id, Some(continues_at));
                stripped.checks += 1;
            }
        }
        if stripped.checks > 0 {
            blocks.remove_unreachable();
            *body = blocks.to_body();
            // What is left only jumps on to a `ret`; without one it is a loop.
            let mut returns = false;
            let only_jumps = body.instructions.iter().all(|insn| {
                returns |= insn.opcode == OpCode::Ret;
                matches!(
                    insn.opcode,
                    OpCode::Ret | OpCode::Nop | OpCode::Br | OpCode::Br_S
                )
            });
            emptied = only_jumps && returns;
        }
        stripped.guard_types = removed.into_iter().collect();
    });

    if emptied {
        stripped.removed_initializer = global.remove_method(&initializer);
    }
    stripped
}

/// The guard type `insn` calls into, if it is a guard call: a `call` of a
/// static `void ()` method of one of `guard_types`. Such a call takes nothing
/// from the evaluation stack and leaves nothing on it, so it can be removed
/// wherever it stands.
#[allow(clippy::mutable_key_type)]
fn guard_called(
    insn: &Instruction,
    guard_types: &HashSet<Entry<TypeDef>>,
) -> Option<Entry<TypeDef>> {
    if insn.opcode != OpCode::Call {
        return None;
    }
    let MemberToken::Method(callee) = insn.callee()? else {
        return None;
    };
    let callee = callee.get();
    let plain = callee.is_static()
        && callee.body.is_some()
        && callee.signature.params.is_empty()
        && callee.signature.ret == TypeSig::VOID
        && callee.generic_params.is_empty();
    let owner = callee.declaring_type.upgrade()?;
    (plain && guard_types.contains(&owner)).then_some(owner)
}

/// The types of `module` that exist only to be run from `initializer`: see
/// the module docs for what makes one.
#[allow(clippy::mutable_key_type)]
fn guard_types(
    module: &Module,
    global: &Entry<TypeDef>,
    initializer: &Entry<Method>,
) -> HashSet<Entry<TypeDef>> {
    // Only types the initializer calls can be guards.
    let mut candidates: HashSet<Entry<TypeDef>> = HashSet::new();
    if let Some(body) = initializer.get().body.as_ref() {
        for insn in &body.instructions {
            if let Some(MemberToken::Method(callee)) = insn.callee() {
                candidates.extend(callee.get().declaring_type.upgrade());
            }
        }
    }
    candidates.retain(|ty| {
        *ty != *global
            && module.types.contains(ty)
            && is_static_holder(&ty.get())
            && is_hostile(&ty.get())
            // It uses no other type of the module.
            && module
                .referenced_types(ty)
                .iter()
                .all(|referenced| referenced.is_same_or_nested_in(ty))
    });
    if candidates.is_empty() {
        return candidates;
    }
    // And no other type of the module uses it. The global type may, through
    // its initializer alone.
    for user in module.all_types() {
        if candidates.is_empty() {
            break;
        }
        if candidates
            .iter()
            .any(|guard| user.is_same_or_nested_in(guard))
        {
            continue;
        }
        if user == *global {
            for method in user.get().methods.iter().filter(|m| *m != initializer) {
                for owner in member_owners(&method.get()) {
                    candidates.remove(&owner);
                }
            }
            continue;
        }
        for referenced in module.referenced_types(&user) {
            candidates.remove(&referenced);
        }
    }
    candidates
}

/// The in-module types whose members the code of `method` names.
fn member_owners(method: &Method) -> Vec<Entry<TypeDef>> {
    let Some(body) = method.body.as_ref() else {
        return Vec::new();
    };
    body.instructions
        .iter()
        .filter_map(|insn| match &insn.operand {
            Operand::Token(MemberToken::Method(callee)) => callee.get().declaring_type.upgrade(),
            Operand::Token(MemberToken::Field(field)) => field.get().declaring_type.upgrade(),
            Operand::Token(MemberToken::TypeDef(ty)) => Some(ty.clone()),
            _ => None,
        })
        .collect()
}

/// Whether the code of `ty` can end the process or reaches into it natively.
fn is_hostile(ty: &TypeDef) -> bool {
    ty.methods.iter().any(|method| {
        let method = method.get();
        method.flags.contains(MethodFlags::PinvokeImpl)
            || method
                .body
                .as_ref()
                .is_some_and(|body| body.instructions.iter().any(ends_process))
    })
}

/// Whether `insn` calls `Environment.Exit` or `Environment.FailFast`.
fn ends_process(insn: &Instruction) -> bool {
    matches!(
        insn.callee().and_then(|callee| callee.well_known_method()),
        Some(WellKnownMethod::Environment(
            EnvironmentMethod::Exit | EnvironmentMethod::FailFast
        ))
    )
}

/// If block `id` ends in a debugger exit, the block the program continues at
/// when no debugger is attached:
///
/// ```text
/// id:    …; call Debugger.get_IsAttached; brfalse L
/// exit:  ldc.i4 n; call Environment.Exit        // reached from `id` only
/// L:     …
/// ```
///
/// Blocks that only jump on may stand between `id` and `exit`, and `exit` may
/// end in a jump of its own, as unflattening leaves them.
fn debugger_exit(blocks: &Blocks, id: BlockId) -> Option<BlockId> {
    let block = &blocks[id];
    let [.., check, branch] = block.instructions.as_slice() else {
        return None;
    };
    let checks_debugger = check.callee().and_then(|callee| callee.well_known_method())
        == Some(WellKnownMethod::Debugger(DebuggerMethod::GetIsAttached));
    if !checks_debugger || !matches!(branch.opcode, OpCode::Brfalse | OpCode::Brfalse_S) {
        return None;
    }
    let [continues_at] = block.targets() else {
        return None;
    };
    let mut from = id;
    let mut exit = block.fall_through()?;
    for _ in 0..blocks.len() {
        if !is_empty_forwarder(&blocks[exit]) || blocks.predecessors(exit) != [from] {
            break;
        }
        from = exit;
        let jump = &blocks[exit];
        exit = jump
            .fall_through()
            .or_else(|| jump.targets().first().copied())?;
    }
    let (code, call) = match blocks[exit].instructions.as_slice() {
        [code, call] => (code, call),
        [code, call, jump] if matches!(jump.opcode, OpCode::Br | OpCode::Br_S) => (code, call),
        _ => return None,
    };
    let only_exits = code.const_value().is_some()
        && matches!(
            call.callee().and_then(|callee| callee.well_known_method()),
            Some(WellKnownMethod::Environment(EnvironmentMethod::Exit))
        );
    let reached_from_here_only = blocks.predecessors(exit) == [from];
    (only_exits && reached_from_here_only && exit != *continues_at).then_some(*continues_at)
}

#[cfg(test)]
mod tests {
    use super::*;
    use hao::dotnet::il::Emitter;
    use hao::prelude::*;

    fn module() -> Module {
        Module::new("T", ModuleKind::Dll, TargetRuntime::NetCore(9))
    }

    fn void() -> MethodSig {
        MethodSig::new_static(TypeSig::VOID, vec![])
    }

    /// A static holder whose `Check` exits the process.
    fn exiting_holder(module: &mut Module, name: &str) -> (Entry<TypeDef>, Entry<Method>) {
        let exit = module
            .import_well_known_method(EnvironmentMethod::Exit)
            .unwrap();
        let holder = module.add_static_class("T", name).unwrap();
        let check = holder.add_method(Method::public_static("Check", void()).with_body(
            Emitter::build(|e| {
                e.ldc_i4(1).call(exit.clone()).ret();
            }),
        ));
        (holder, check)
    }

    fn set_initializer(module: &Module, body: MethodBody) -> Entry<Method> {
        module
            .global_type()
            .unwrap()
            .add_method(Method::new_cctor().with_body(body))
    }

    fn initializer_calls(module: &Module) -> usize {
        let global = module.global_type().unwrap();
        let global = global.get();
        global
            .methods
            .iter()
            .filter(|m| m.get().is_cctor())
            .map(|m| {
                let m = m.get();
                let body = m.body.as_ref().unwrap();
                body.instructions.iter().filter(|i| i.is_call()).count()
            })
            .sum()
    }

    #[test]
    fn an_isolated_exiting_holder_is_a_guard() {
        let mut module = module();
        let (holder, check) = exiting_holder(&mut module, "Guard");
        set_initializer(
            &module,
            Emitter::build(|e| {
                e.call(check.clone()).ret();
            }),
        );
        let stripped = strip_module_initializer_guards(&mut module);
        assert_eq!(stripped.checks, 1);
        assert_eq!(stripped.guard_types, [holder]);
        assert!(stripped.removed_initializer);
        assert!(!module
            .global_type()
            .unwrap()
            .get()
            .methods
            .iter()
            .any(|m| m.get().is_cctor()));
    }

    #[test]
    fn the_rest_of_an_initializer_stays() {
        let mut module = module();
        let (_, check) = exiting_holder(&mut module, "Guard");
        let user = module.add_static_class("T", "Startup").unwrap();
        let init = user.add_method(Method::public_static("Init", void()).with_body(
            Emitter::build(|e| {
                e.ret();
            }),
        ));
        set_initializer(
            &module,
            Emitter::build(|e| {
                e.call(check.clone()).call(init.clone()).ret();
            }),
        );
        let stripped = strip_module_initializer_guards(&mut module);
        assert_eq!(stripped.checks, 1);
        assert!(!stripped.removed_initializer);
        assert_eq!(
            initializer_calls(&module),
            1,
            "Startup.Init is still called"
        );
    }

    #[test]
    fn a_holder_the_module_uses_is_not_a_guard() {
        let mut module = module();
        let (_, check) = exiting_holder(&mut module, "Shutdown");
        let user = module.add_static_class("T", "User").unwrap();
        user.add_method(
            Method::public_static("Quit", void()).with_body(Emitter::build(|e| {
                e.call(check.clone()).ret();
            })),
        );
        set_initializer(
            &module,
            Emitter::build(|e| {
                e.call(check.clone()).ret();
            }),
        );
        assert_eq!(strip_module_initializer_guards(&mut module).checks, 0);
        assert_eq!(initializer_calls(&module), 1);
    }

    #[test]
    fn a_holder_that_only_sets_things_up_is_not_a_guard() {
        let mut module = module();
        let setup = module.add_static_class("T", "Setup").unwrap();
        let run = setup.add_method(
            Method::public_static("Run", void()).with_body(Emitter::build(|e| {
                e.ret();
            })),
        );
        set_initializer(
            &module,
            Emitter::build(|e| {
                e.call(run.clone()).ret();
            }),
        );
        assert_eq!(strip_module_initializer_guards(&mut module).checks, 0);
        assert_eq!(initializer_calls(&module), 1);
    }

    /// `if (Debugger.IsAttached) { <extra>; Environment.Exit(0); }`
    fn debugger_check(module: &mut Module, extra_work: bool) {
        let attached = module
            .import_well_known_method(DebuggerMethod::GetIsAttached)
            .unwrap();
        let exit = module
            .import_well_known_method(EnvironmentMethod::Exit)
            .unwrap();
        set_initializer(
            module,
            Emitter::build(|e| {
                let done = e.label();
                e.call(attached.clone()).branch(OpCode::Brfalse, done);
                if extra_work {
                    e.ldc_i4(5).pop();
                }
                e.ldc_i4(0).call(exit.clone());
                e.mark(done);
                e.ret();
            }),
        );
    }

    #[test]
    fn a_debugger_exit_is_removed() {
        let mut module = module();
        debugger_check(&mut module, false);
        let stripped = strip_module_initializer_guards(&mut module);
        assert_eq!(stripped.checks, 1);
        assert!(stripped.removed_initializer);
    }

    /// The check above with its blocks out of line, each reached by a jump.
    #[test]
    fn a_debugger_exit_reached_through_jumps_is_removed() {
        let mut module = module();
        let attached = module
            .import_well_known_method(DebuggerMethod::GetIsAttached)
            .unwrap();
        let exit = module
            .import_well_known_method(EnvironmentMethod::Exit)
            .unwrap();
        set_initializer(
            &module,
            Emitter::build(|e| {
                let (check, exits, done) = (e.label(), e.label(), e.label());
                e.branch(OpCode::Br, check);
                e.mark(exits);
                e.ldc_i4(0).call(exit.clone()).branch(OpCode::Br, done);
                e.mark(check);
                e.call(attached.clone()).branch(OpCode::Brfalse, done);
                e.branch(OpCode::Br, exits);
                e.mark(done);
                e.ret();
            }),
        );
        assert!(has_module_initializer_guards(&module));
        let stripped = strip_module_initializer_guards(&mut module);
        assert_eq!(stripped.checks, 1);
        assert!(stripped.removed_initializer);
    }

    /// `if (Debugger.IsAttached) Environment.Exit(0); while (true) { }`
    #[test]
    fn an_initializer_that_loops_after_its_check_is_kept() {
        let mut module = module();
        let attached = module
            .import_well_known_method(DebuggerMethod::GetIsAttached)
            .unwrap();
        let exit = module
            .import_well_known_method(EnvironmentMethod::Exit)
            .unwrap();
        set_initializer(
            &module,
            Emitter::build(|e| {
                let forever = e.label();
                e.call(attached.clone()).branch(OpCode::Brfalse, forever);
                e.ldc_i4(0).call(exit.clone());
                e.mark(forever);
                e.branch(OpCode::Br, forever);
            }),
        );
        let stripped = strip_module_initializer_guards(&mut module);
        assert_eq!(stripped.checks, 1);
        assert!(!stripped.removed_initializer);
    }

    #[test]
    fn a_debugger_branch_that_does_more_than_exit_is_kept() {
        let mut module = module();
        debugger_check(&mut module, true);
        assert_eq!(strip_module_initializer_guards(&mut module).checks, 0);
        assert_eq!(initializer_calls(&module), 2);
    }
}
