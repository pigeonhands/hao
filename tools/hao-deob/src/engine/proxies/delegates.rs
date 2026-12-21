//! Static delegate dispatch: a delegate field bound once in a `.cctor`, whose
//! `Invoke` sites are folded back to direct calls.

use std::collections::{HashMap, HashSet};

use crate::engine::access::accessible_from;
use crate::engine::blocks::Blocks;
use hao::dotnet::entries::{Entry, Field, TypeDef};
use hao::dotnet::il::{Instruction, MemberToken, OpCode, Operand, SlotAccess};
use hao::Module;

/// Rewrites delegate-dispatch call sites (`ldsfld F; <args>; callvirt Invoke`)
/// back to direct `call target`, for every static delegate field `F` bound once
/// to a static method. Returns how many sites were redirected.
#[allow(clippy::mutable_key_type)] // `Entry` keys hash/compare by pointer identity, so interior mutability is irrelevant here.
pub(super) fn inline_delegate_dispatch(module: &Module) -> usize {
    let delegates = static_delegate_targets(module);
    if delegates.is_empty() {
        return 0;
    }
    let mut redirected = 0usize;
    for method in module.all_methods() {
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

/// Maps each static delegate field that is bound exactly once, **in a `.cctor`**,
/// by the canonical `ldnull; ldftn target; newobj …::.ctor; stsfld F` sequence
/// over a *static* target — to that target. A field bound more than once, by any
/// other sequence, or outside a `.cctor` is excluded.
///
/// The `.cctor` restriction preserves the pre-binding null window: a field bound
/// in an ordinary method is null until that method runs, so an `Invoke` before
/// the binding would throw — folding it to a direct call would change behaviour.
/// A `.cctor` runs before any use of the type, so its binding dominates every
/// `Invoke` site and the field is genuinely a constant dispatcher.
#[allow(clippy::mutable_key_type)] // `Entry` keys hash/compare by pointer identity, so interior mutability is irrelevant here.
fn static_delegate_targets(module: &Module) -> HashMap<Entry<Field>, MemberToken> {
    let mut targets: HashMap<Entry<Field>, MemberToken> = HashMap::new();
    let mut ineligible: HashSet<Entry<Field>> = HashSet::new();

    for method in module.all_methods() {
        let md = method.get();
        let Some(body) = md.body.as_ref() else {
            continue;
        };
        let code = &body.instructions;
        for (k, insn) in code.iter().enumerate() {
            // A field whose address is taken can be written through it.
            if insn.opcode == OpCode::Ldsflda {
                if let Operand::Token(MemberToken::Field(field)) = &insn.operand {
                    ineligible.insert(field.clone());
                }
                continue;
            }
            if insn.opcode != OpCode::Stsfld {
                continue;
            }
            let Operand::Token(MemberToken::Field(field)) = &insn.operand else {
                continue;
            };
            match delegate_binding(code, k) {
                // A single canonical binding inside a `.cctor`: the field is a
                // constant dispatcher. A second one makes it ineligible.
                Some(target) if md.is_cctor() => {
                    if targets.insert(field.clone(), target).is_some() {
                        ineligible.insert(field.clone());
                    }
                }
                // Bound outside a `.cctor` (a pre-binding null window), or stored
                // by any other sequence: not a provably-constant dispatcher.
                _ => {
                    ineligible.insert(field.clone());
                }
            }
        }
    }

    targets.retain(|f, _| !ineligible.contains(f));
    targets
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
                && matches!(code[j].opcode, OpCode::Call | OpCode::Callvirt)
                && code[j].callee().map(|t| t.name()).as_deref() == Some("Invoke")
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
