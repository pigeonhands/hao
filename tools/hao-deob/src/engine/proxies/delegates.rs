//! Static delegate dispatch: a delegate field bound once in a `.cctor`, whose
//! `Invoke` sites are folded back to direct calls.

use std::collections::{HashMap, HashSet};

use crate::engine::access::accessible_from;
use crate::engine::blocks::Blocks;
use hao::dotnet::entries::{Entry, Field, Method, TypeDef, TypeDefOrRef};
use hao::dotnet::il::{Instruction, MemberToken, OpCode, Operand, SlotAccess};
use hao::dotnet::signature::{MethodSig, TypeSig};

/// Rewrites delegate-dispatch call sites (`ldsfld F; <args>; callvirt Invoke`)
/// back to direct `call target`, for every static delegate field `F` bound once
/// to a static method. Returns how many sites were redirected.
#[allow(clippy::mutable_key_type)] // `Entry` keys hash/compare by pointer identity, so interior mutability is irrelevant here.
pub(super) fn inline_delegate_dispatch(methods: &[Entry<Method>]) -> usize {
    let delegates = static_delegate_targets(methods);
    if delegates.is_empty() {
        return 0;
    }
    let mut redirected = 0usize;
    for method in methods {
        let Some(caller_type) = method.get().declaring_type.upgrade() else {
            continue;
        };
        method.edit_body(|body| {
            let Ok(mut blocks) = Blocks::from_body(body) else {
                return;
            };
            let mut here = 0usize;
            for id in blocks.block_ids() {
                let code = &mut blocks.block_mut(id).instructions;
                here += rewrite_delegate_calls(code, &delegates, &caller_type);
            }
            if here > 0 {
                redirected += here;
                *body = blocks.to_body();
            }
        });
    }
    redirected
}

/// Maps each static delegate field with a single, unconditional binding to a
/// static method, to that method.
///
/// The binding is the canonical `ldnull; ldftn target; newobj …::.ctor;
/// stsfld F`, and it must be the field's only store in the module, lie in the
/// `.cctor` of the field's declaring type, and sit whole in that `.cctor`'s
/// entry block: every later use of the type then sees the field bound, to
/// that one method. A binding anywhere else leaves a window in which the
/// field is null (an ordinary method, another type's `.cctor`) or may not run
/// at all (one arm of a branch); one reached by a jump may wrap whichever
/// method the jump's source pushed. The target's signature must equal the
/// delegate's `Invoke`, so the direct call takes the same arguments.
#[allow(clippy::mutable_key_type)] // `Entry` keys hash/compare by pointer identity, so interior mutability is irrelevant here.
fn static_delegate_targets(methods: &[Entry<Method>]) -> HashMap<Entry<Field>, MemberToken> {
    let mut targets: HashMap<Entry<Field>, MemberToken> = HashMap::new();
    let mut ineligible: HashSet<Entry<Field>> = HashSet::new();

    for method in methods {
        let md = method.get();
        let Some(body) = md.body.as_ref() else {
            continue;
        };
        if !body
            .instructions
            .iter()
            .any(|insn| matches!(insn.opcode, OpCode::Stsfld | OpCode::Ldsflda))
        {
            continue;
        }
        // The bindings the entry block of a `.cctor` makes of its own type's
        // fields, by the index of their `stsfld` in the body.
        let owner = md.is_cctor().then(|| md.declaring_type.upgrade()).flatten();
        let entry_length = owner
            .as_ref()
            .and_then(|_| Blocks::from_body(body).ok())
            .map_or(0, |blocks| blocks[blocks.entry()].instructions.len());
        let code = &body.instructions;
        for (k, insn) in code.iter().enumerate() {
            let Operand::Token(MemberToken::Field(field)) = &insn.operand else {
                continue;
            };
            let binding = match insn.opcode {
                // A field whose address is taken can be written through it.
                OpCode::Ldsflda => None,
                OpCode::Stsfld => delegate_binding(code, k).filter(|target| {
                    k < entry_length
                        && field.get().declaring_type.upgrade() == owner
                        && wraps_like_invoke(field, target)
                }),
                _ => continue,
            };
            match binding {
                Some(target) if !targets.contains_key(field) => {
                    targets.insert(field.clone(), target);
                }
                // A second store, or one that isn't a dominating binding.
                _ => {
                    ineligible.insert(field.clone());
                }
            }
        }
    }

    targets.retain(|f, _| !ineligible.contains(f));
    targets
}

/// Whether a delegate held by `field` can wrap `target` with the same
/// parameters and return type: for an in-module delegate type, its `Invoke`
/// ([`invokes_like`]) has them. A delegate type of another assembly is taken
/// at its word; the call site still checks the argument count.
fn wraps_like_invoke(field: &Entry<Field>, target: &MemberToken) -> bool {
    let Some(target) = target.method_sig() else {
        return false;
    };
    match &field.get().signature.ty {
        TypeSig::Class(TypeDefOrRef::TypeDef(delegate)) => delegate
            .get()
            .methods
            .iter()
            .any(|method| invokes_like(&method.get(), &target)),
        _ => true,
    }
}

/// Whether `method`, of a delegate type, is the `Invoke` of a delegate that
/// wraps a static method of signature `target`: the runtime-implemented
/// instance method with the same parameters and return type.
fn invokes_like(method: &Method, target: &MethodSig) -> bool {
    method.body.is_none()
        && !method.is_ctor()
        && method.signature.has_this()
        && method.signature.params == target.params
        && method.signature.ret == target.ret
}

/// Whether `call` invokes a delegate wrapping `target`. For an in-module
/// delegate type that is its `Invoke` by shape; for a delegate type of
/// another assembly it is the member the runtime names `Invoke`.
fn is_invoke_of(call: &Instruction, target: &MemberToken) -> bool {
    if !matches!(call.opcode, OpCode::Call | OpCode::Callvirt) {
        return false;
    }
    let (Some(callee), Some(target)) = (call.callee(), target.method_sig()) else {
        return false;
    };
    match callee {
        MemberToken::Method(method) => {
            let method = method.get();
            method
                .declaring_type
                .upgrade()
                .is_some_and(|owner| owner.get().is_delegate())
                && invokes_like(&method, &target)
        }
        MemberToken::MemberRef(_) | MemberToken::MethodSpec(_) => {
            callee.name() == "Invoke"
                && callee
                    .method_sig()
                    .is_some_and(|invoke| invoke.params.len() == target.params.len())
        }
        MemberToken::Field(_)
        | MemberToken::TypeDef(_)
        | MemberToken::TypeRef(_)
        | MemberToken::TypeSpec(_) => false,
    }
}

/// If the `stsfld` at `k` is preceded by `ldnull; ldftn target; newobj …::.ctor`,
/// returns the static `target` the delegate wraps. `None` otherwise (including an
/// instance target, whose receiver is not `ldnull`).
fn delegate_binding(code: &[Instruction], k: usize) -> Option<MemberToken> {
    if k < 3 {
        return None;
    }
    if code[k - 1].opcode != OpCode::Newobj
        || code[k - 2].opcode != OpCode::Ldftn
        || code[k - 3].opcode != OpCode::Ldnull
    {
        return None;
    }
    let Operand::Token(target) = &code[k - 2].operand else {
        return None;
    };
    // A static target has no `this` — matching the `ldnull` receiver above.
    if target.method_sig()?.has_this() {
        return None;
    }
    Some(target.clone())
}

/// Within one block, rewrites each `ldsfld F; <simple pushes>; callvirt Invoke`
/// (for a known delegate field `F`) to drop the field load and retarget the
/// `Invoke` to a static `call target`. Returns how many it rewrote.
#[allow(clippy::mutable_key_type)] // `Entry` keys hash/compare by pointer identity, so interior mutability is irrelevant here.
fn rewrite_delegate_calls(
    code: &mut Vec<Instruction>,
    delegates: &HashMap<Entry<Field>, MemberToken>,
    caller_type: &Entry<TypeDef>,
) -> usize {
    let mut rewritten = 0usize;
    let mut i = 0;
    while i < code.len() {
        if let Some(target) = delegate_field_load(&code[i], delegates) {
            // Count the simple arg pushes between the field load and the call.
            let mut j = i + 1;
            while j < code.len() && is_single_push(&code[j]) {
                j += 1;
            }
            let pushes = j - (i + 1);
            if j < code.len()
                && is_invoke_of(&code[j], &target)
                && code[j].arg_count() == Some(pushes + 1)
                && accessible_from(&target, caller_type)
            {
                // The field load is the receiver (bottom of the Invoke's args),
                // so dropping it and calling the target statically is equivalent.
                code[j] = Instruction::new(OpCode::Call, Operand::Token(target));
                code.remove(i);
                rewritten += 1;
                continue; // re-examine the (shifted) instruction now at `i`
            }
        }
        i += 1;
    }
    rewritten
}

/// The delegate target a `ldsfld F` loads, if `F` is a known delegate field.
#[allow(clippy::mutable_key_type)] // `Entry` keys hash/compare by pointer identity, so interior mutability is irrelevant here.
fn delegate_field_load(
    insn: &Instruction,
    delegates: &HashMap<Entry<Field>, MemberToken>,
) -> Option<MemberToken> {
    if insn.opcode != OpCode::Ldsfld {
        return None;
    }
    let Operand::Token(MemberToken::Field(field)) = &insn.operand else {
        return None;
    };
    delegates.get(field).cloned()
}

/// Whether `insn` pushes exactly one value and pops nothing (so a run of them
/// between a receiver load and a call is exactly that call's arguments): a
/// constant, a local or argument load, or a static field load.
fn is_single_push(insn: &Instruction) -> bool {
    insn.opcode.is_constant_load()
        || matches!(insn.local_access(), Some((SlotAccess::Load, _)))
        || matches!(insn.arg_access(), Some((SlotAccess::Load, _)))
        || insn.opcode == OpCode::Ldsfld
}
