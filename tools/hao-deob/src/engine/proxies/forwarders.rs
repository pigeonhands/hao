//! Thin call forwarders (static and non-virtual instance) and the call-site
//! redirection that inlines them.

use std::collections::HashMap;

use super::field_accessors::field_accessor_target;
use crate::engine::access::accessible_from;
use crate::engine::blocks::{Block, Blocks};
use crate::engine::type_init;
use hao::dotnet::entries::{Entry, Method, TypeDef};
use hao::dotnet::il::{Instruction, MemberToken, OpCode, Operand, SlotAccess};
use hao::dotnet::md::streams::tables_stream::{MethodFlags, MethodImplFlags};

/// Rewrites calls to thin forwarders (static or non-virtual instance) back to the
/// direct call they forward to. Returns how many call sites were redirected.
#[allow(clippy::mutable_key_type)] // `Entry` keys hash/compare by pointer identity, so interior mutability is irrelevant here.
pub(super) fn inline_thin_forwarders(methods: &[Entry<Method>]) -> usize {
    // Pointer-keyed map (`Entry` hashes/compares by identity): forwarder method ->
    // the (opcode, target) it forwards to. Lookup at each call site is then O(1),
    // not a linear scan over every forwarder.
    let forwarders: HashMap<Entry<Method>, (OpCode, MemberToken)> = methods
        .iter()
        .filter_map(|m| {
            // A thin call forwarder, or (same mechanics, different inner op) a
            // thin field accessor: in both cases every `call m` becomes the single
            // inner instruction the proxy forwards to.
            forwarder_target(m)
                .or_else(|| field_accessor_target(m))
                .map(|t| (m.clone(), t))
        })
        .collect();
    if forwarders.is_empty() {
        return 0;
    }

    let mut inlined = 0usize;
    for method in methods {
        let Some(caller_type) = method.get().declaring_type.upgrade() else {
            continue;
        };
        method.edit_body(|body| {
            for insn in &mut body.instructions {
                if !matches!(insn.opcode, OpCode::Call | OpCode::Callvirt) {
                    continue;
                }
                let Operand::Token(MemberToken::Method(callee)) = &insn.operand else {
                    continue;
                };
                let Some((inner, target)) = forwarders.get(callee) else {
                    continue;
                };
                // The caller must be allowed to reference the target itself: a
                // public forwarder to a private method can't be bypassed from
                // another type.
                if !accessible_from(target, &caller_type) {
                    continue;
                }
                if skips_observable_initializer(callee, target, &caller_type) {
                    continue;
                }
                let instance_forwarder = !callee.get().is_static();
                let Some(opcode) =
                    redirected_opcode(insn.opcode, instance_forwarder, *inner, target)
                else {
                    continue;
                };
                insn.opcode = opcode;
                insn.operand = Operand::Token(target.clone());
                inlined += 1;
            }
        });
    }
    inlined
}

/// Whether a caller in `caller_type` redirected past `forwarder` to `target`
/// would no longer run a type initializer that can be observed: calling the
/// forwarder may be the first use of its type, and the redirected instruction
/// uses the target's type instead.
fn skips_observable_initializer(
    forwarder: &Entry<Method>,
    target: &MemberToken,
    caller_type: &Entry<TypeDef>,
) -> bool {
    let Some(owner) = forwarder.get().declaring_type.upgrade() else {
        return false;
    };
    // Code of the type itself runs after (or within) its initialization, and
    // a use of a member of the same type runs the same initializer.
    if owner == *caller_type || member_owner(target).as_ref() == Some(&owner) {
        return false;
    }
    type_init::runs_initializer_when_called(&owner.get())
        && !type_init::initializes_silently(&owner)
}

/// The in-module type declaring the method or field `token` names.
fn member_owner(token: &MemberToken) -> Option<Entry<TypeDef>> {
    match token {
        MemberToken::Method(method) => method.get().declaring_type.upgrade(),
        MemberToken::Field(field) => field.get().declaring_type.upgrade(),
        MemberToken::MemberRef(_)
        | MemberToken::MethodSpec(_)
        | MemberToken::TypeDef(_)
        | MemberToken::TypeRef(_)
        | MemberToken::TypeSpec(_) => None,
    }
}

/// The opcode a call site `site` (`call`/`callvirt` of a forwarder) becomes
/// when redirected to the forwarder's inner instruction `inner` on `target`,
/// or `None` when no single instruction keeps the call's behaviour.
///
/// A `callvirt` of an instance forwarder null-checks the receiver before the
/// forwarder runs, so what replaces it must too: a `callvirt` of an instance
/// target does. A forwarder that reaches an instance target with `call`
/// doesn't check, so the site keeps `callvirt`, which is only the same call
/// when the target can't be overridden (an in-module non-virtual method). A
/// static target takes the receiver as an ordinary argument and never checks
/// it; such a site is left alone.
fn redirected_opcode(
    site: OpCode,
    instance_forwarder: bool,
    inner: OpCode,
    target: &MemberToken,
) -> Option<OpCode> {
    let instance_target = target.method_sig().is_some_and(|sig| sig.has_this());
    let checks_receiver = site == OpCode::Callvirt && instance_forwarder;
    match inner {
        _ if !checks_receiver => Some(inner),
        OpCode::Callvirt if instance_target => Some(OpCode::Callvirt),
        OpCode::Call if instance_target => match target {
            MemberToken::Method(method) if !method.get().flags.contains(MethodFlags::Virtual) => {
                Some(OpCode::Callvirt)
            }
            _ => None,
        },
        _ => None,
    }
}

/// If `method` is a thin forwarder — body `ldarg.0 … ldarg.(total-1);
/// <call|callvirt> target; ret` that forwards all of its arguments (the receiver
/// included, for an instance method) to one call, or a static `ldarg…; newobj
/// ctor; ret` allocation forwarder — returns the inner `(opcode, target)`.
/// `None` otherwise.
///
/// Static or non-virtual-instance only: redirecting a caller of a *virtual*
/// forwarder could change dispatch, so those are left alone. Constructors and
/// other special-name methods are never forwarders, nor is a synchronized
/// method.
///
/// Leading empty unconditional-jump blocks are skipped first: a folded
/// opaque-field guard leaves a `br`-chain in front of the real body (hao-obf
/// guards every method, proxies included), which would otherwise hide the thin
/// shape.
pub(super) fn forwarder_target(method: &Entry<Method>) -> Option<(OpCode, MemberToken)> {
    let md = method.get();
    if md.special_name().is_some() {
        return None;
    }
    // A synchronized method holds a lock around the call it forwards.
    if md.impl_flags.contains(MethodImplFlags::Synchronized) {
        return None;
    }
    // Instance forwarders must be non-virtual to keep redirection sound; `this`
    // is their implicit first argument.
    let this_count = if md.is_static() {
        0
    } else {
        if md.flags.contains(MethodFlags::Virtual) {
            return None;
        }
        1
    };
    let body = md.body.as_ref()?;
    let total = md.signature.params.len() + this_count;
    if !forwards_arguments_somewhere(&body.instructions, total) {
        return None;
    }

    let blocks = Blocks::from_body(body).ok()?;
    let block = first_real_block(&blocks)?;
    match_thin_forwarder(&block.instructions, total, md.is_static(), method)
}

/// Whether `code` holds `ldarg.0 … ldarg.(total-1); <op>; ret` anywhere: the
/// whole of a thin forwarder's or field accessor's real block, whatever jumps
/// and dead code surround it. Cheap enough to ask before building the graph.
pub(super) fn forwards_arguments_somewhere(code: &[Instruction], total: usize) -> bool {
    code.windows(total + 2)
        .any(|window| window[total + 1].opcode == OpCode::Ret && loads_arguments(&window[..total]))
}

/// Whether `code` is `ldarg.0; ldarg.1; …`, in order.
pub(super) fn loads_arguments(code: &[Instruction]) -> bool {
    code.iter()
        .enumerate()
        .all(|(i, insn)| insn.arg_access() == Some((SlotAccess::Load, i as u16)))
}

/// The first block control reaches from the entry that does more than jump
/// on (see [`is_empty_forwarder`]), or `None` for a cyclic chain of jumps.
pub(super) fn first_real_block(blocks: &Blocks) -> Option<&Block> {
    let mut id = blocks.entry();
    for _ in 0..=blocks.len() {
        let block = &blocks[id];
        if !is_empty_forwarder(block) {
            return Some(block);
        }
        id = block
            .fall_through()
            .or_else(|| block.targets().first().copied())?;
    }
    None
}

/// A block that only forwards control: no real instructions, a single
/// unconditional successor (an empty fall-through, or just a `br`).
fn is_empty_forwarder(block: &Block) -> bool {
    match block.instructions.as_slice() {
        [] => block.fall_through().is_some() && block.targets().is_empty(),
        [only] => {
            matches!(only.opcode, OpCode::Br | OpCode::Br_S)
                && block.targets().len() == 1
                && block.fall_through().is_none()
        }
        _ => false,
    }
}

/// Matches `ldarg.0 … ldarg.(total-1); <call|callvirt> target; ret`, returning
/// the inner `(opcode, target)` (not a self-forward). A static forwarder may also
/// end in `newobj ctor`: it pops the same `total` arguments and pushes the one
/// object it returns, so the call site can become that `newobj` directly.
fn match_thin_forwarder(
    code: &[Instruction],
    total: usize,
    is_static: bool,
    method: &Entry<Method>,
) -> Option<(OpCode, MemberToken)> {
    if code.len() != total + 2 || code[total + 1].opcode != OpCode::Ret {
        return None;
    }
    if !loads_arguments(&code[..total]) {
        return None;
    }
    let call = &code[total];
    let allowed = match call.opcode {
        OpCode::Call | OpCode::Callvirt => true,
        OpCode::Newobj => is_static,
        _ => false,
    };
    if !allowed {
        return None;
    }
    let Operand::Token(target) = &call.operand else {
        return None;
    };
    if let MemberToken::Method(t) = target {
        if t.ptr_eq(method) {
            return None;
        }
    }
    Some((call.opcode, target.clone()))
}
