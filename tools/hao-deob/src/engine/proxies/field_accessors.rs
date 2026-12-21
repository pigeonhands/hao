//! Field-proxy accessors: recognizing a thin field accessor and sweeping the
//! accessors left dead once their callers are inlined.

use std::collections::HashSet;

use super::forwarders::{first_real_block, forwards_arguments_somewhere, loads_arguments};
use crate::engine::access::method_externally_visible;
use crate::engine::blocks::Blocks;
use crate::engine::interp;
use hao::dotnet::entries::{Entry, Method, TypeDef};
use hao::dotnet::il::{Instruction, MemberToken, OpCode, Operand};
use hao::Module;

/// If `method` is a thin **field accessor** — a static method whose whole body
/// forwards its arguments to one intra-module field access — returns the
/// `(field opcode, field token)` a `call` to it becomes. The four hao-obf
/// field-proxy shapes (argument count = the method's parameter count, all
/// static):
///
/// ```text
///   get static:   ldsfld F; ret                     -> (Ldsfld, F)
///   set static:   ldarg.0; stsfld F; ret            -> (Stsfld, F)
///   get instance: ldarg.0; ldfld F; ret             -> (Ldfld, F)
///   set instance: ldarg.0; ldarg.1; stfld F; ret    -> (Stfld, F)
/// ```
///
/// The stack shapes line up with the call site, so rewriting `call accessor` to
/// the single field instruction is behaviour-preserving. Only an **intra-module**
/// field ([`MemberToken::Field`]) is accepted, matching hao-obf's field proxy
/// (external fields are left alone). `None` for anything else. A leading
/// empty-forwarder `br`-chain (a folded opaque guard) is skipped first, as in
/// [`forwarder_target`].
pub(super) fn field_accessor_target(method: &Entry<Method>) -> Option<(OpCode, MemberToken)> {
    let md = method.get();
    // Field proxies are always static (an instance accessor takes its receiver as
    // an explicit argument); a special-name method is never a proxy.
    if md.special_name().is_some() || !md.is_static() {
        return None;
    }
    let body = md.body.as_ref()?;
    let nargs = md.signature.params.len();
    if !forwards_arguments_somewhere(&body.instructions, nargs) {
        return None;
    }

    let blocks = Blocks::from_body(body).ok()?;
    let block = first_real_block(&blocks)?;
    match_field_accessor(&block.instructions, nargs)
}

/// Matches `ldarg.0 … ldarg.(nargs-1); <field op> F; ret`, returning the inner
/// `(field opcode, field token)`. The field op and `nargs` must agree (a getter
/// takes one fewer argument than a setter, an instance accessor one more than the
/// matching static one), and `F` must be an intra-module field.
fn match_field_accessor(code: &[Instruction], nargs: usize) -> Option<(OpCode, MemberToken)> {
    if code.len() != nargs + 2 || code[nargs + 1].opcode != OpCode::Ret {
        return None;
    }
    if !loads_arguments(&code[..nargs]) {
        return None;
    }
    let access = &code[nargs];
    // The argument count pins down which access this must be, so a malformed
    // proxy (wrong arity for its op) is rejected rather than miscompiled.
    let shape_ok = matches!(
        (access.opcode, nargs),
        (OpCode::Ldsfld, 0) | (OpCode::Stsfld, 1) | (OpCode::Ldfld, 1) | (OpCode::Stfld, 2)
    );
    if !shape_ok {
        return None;
    }
    match &access.operand {
        Operand::Token(token @ MemberToken::Field(_)) => Some((access.opcode, token.clone())),
        _ => None,
    }
}

/// Removes the field-proxy accessors in `candidates` (a snapshot taken *before*
/// inlining) that nothing in the module still references. Returns how many were
/// removed.
///
/// Conservative: a candidate is dropped only when **nothing in the module** still
/// names it — no instruction, through whatever token, and no property or event it
/// is an accessor of — and it is **not the entry point**. Each is a `static`
/// method, so removing a dead one disturbs no virtual slot and no live code. One still reached only from another
/// (also dead) proxy is kept this round and swept on a later one.
#[allow(clippy::mutable_key_type)] // `Entry` keys hash/compare by pointer identity.
pub(super) fn remove_dead_field_proxies(module: &Module, candidates: &[Entry<Method>]) -> usize {
    if candidates.is_empty() {
        return 0;
    }

    let referenced = referenced_methods(module);
    let entry = module.entry_point.clone();
    let mut removed = 0usize;
    for cand in candidates {
        if referenced.contains(cand) {
            continue;
        }
        // Another assembly may call it: it is part of the module's API, not
        // provably the protector's.
        if method_externally_visible(cand) {
            continue;
        }
        if entry.as_ref().is_some_and(|e| e.ptr_eq(cand)) {
            continue;
        }
        if let Some(dt) = cand.get().declaring_type.upgrade() {
            if TypeDef::remove_method(&dt, cand) {
                removed += 1;
            }
        }
    }
    removed
}

/// The in-module methods an instruction, a property or an event names.
#[allow(clippy::mutable_key_type)] // `Entry` keys hash/compare by pointer identity.
fn referenced_methods(module: &Module) -> HashSet<Entry<Method>> {
    let mut referenced: HashSet<Entry<Method>> = HashSet::new();
    for method in module.all_methods() {
        if let Some(body) = method.get().body.as_ref() {
            for insn in &body.instructions {
                if let Operand::Token(token) = &insn.operand {
                    referenced.extend(interp::callee_method(token));
                }
            }
        }
    }
    for ty in module.all_types() {
        let ty = ty.get();
        for property in &ty.properties {
            let property = property.get();
            referenced.extend(property.getter.iter().cloned());
            referenced.extend(property.setter.iter().cloned());
            referenced.extend(property.other_methods.iter().cloned());
        }
        for event in &ty.events {
            let event = event.get();
            referenced.extend(event.add.iter().cloned());
            referenced.extend(event.remove.iter().cloned());
            referenced.extend(event.fire.iter().cloned());
            referenced.extend(event.other_methods.iter().cloned());
        }
    }
    referenced
}
