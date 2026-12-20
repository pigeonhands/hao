//! Reverse of reference-proxy / call-indirection and field-proxy protection
//! (hao-obf's and any equivalent thin forwarder, delegate dispatcher or field
//! accessor).
//!
//! These shapes are restored to direct calls / field accesses:
//!
//! - **Static thin forwarders** — hao-obf's reference proxy: a generated static
//!   method whose whole body is `ldarg.0 … ldarg.(k-1); <call|callvirt> target;
//!   ret`. Every `call forwarder` is rewritten back to `<op> target`.
//! - **Instance thin forwarders** — the same shape on a *non-virtual* instance
//!   method (`ldarg.0` is `this`); callers are redirected the same way.
//! - **Delegate dispatch** — a static delegate field bound once to a static
//!   method (`ldnull; ldftn target; newobj …::.ctor; stsfld F`), invoked as
//!   `ldsfld F; <args>; callvirt Invoke`. The field load is dropped and the
//!   `Invoke` retargeted to a direct `call target`.
//! - **Field accessors** — hao-obf's field proxy: a generated static method
//!   whose whole body is one intra-module field access forwarding its arguments —
//!   `ldsfld F; ret` (get static), `ldarg.0; stsfld F; ret` (set static),
//!   `ldarg.0; ldfld F; ret` (get instance) or `ldarg.0; ldarg.1; stfld F; ret`
//!   (set instance). Every `call accessor` is rewritten back to the single field
//!   instruction; the stack shapes line up exactly.
//!
//! Each is behaviour-preserving: a method (or delegate) that does nothing but
//! forward its arguments to one call or field access is semantically equal to
//! that access, so redirecting its callers is sound — when the caller may
//! reference the target itself (a public forwarder to a private method is
//! left alone), and keeping a `callvirt` site's null check. Only non-virtual
//! forwarders are recognized, so no virtual dispatch is lost; a delegate field
//! whose address is taken (`ldsflda`) is not a constant dispatcher.
//!
//! After inlining, a recognized field proxy with no remaining token references
//! anywhere in the module is itself removed ([`remove_dead_field_proxies`]) —
//! unless another assembly could call it. A reference-proxy forwarder on an
//! injected type is swept with that type, but a field proxy lives on the
//! user's own type, so it must be dropped individually.

use std::collections::{HashMap, HashSet};

use crate::engine::access::{accessible_from, method_externally_visible};
use crate::engine::blocks::Blocks;
use hao::dotnet::entries::{Entry, Field, Method, TypeDef};
use hao::dotnet::il::{Instruction, MemberToken, OpCode, Operand};
use hao::dotnet::md::streams::tables_stream::MethodFlags;
use hao::Module;

/// Restores all recognized proxy/indirection shapes in `module` to direct calls.
/// Returns how many call sites were redirected.
pub fn inline_forwarders(module: &Module) -> usize {
    // Delegate dispatch runs first: it rewrites every `ldsfld F; <args>; callvirt
    // Invoke` (a static-delegate dispatch) back to a direct `call target`,
    // *including the body of a delegate-based reference proxy* — hao-obf's
    // `Delegate` mode generates a forwarder whose body is exactly that shape.
    // Collapsing it first turns such a proxy into a plain `ldarg…; call; ret`
    // thin forwarder, which the thin-forwarder pass then inlines at its call
    // sites. Run the other order and the proxy's delegate-Invoke body is never
    // recognized as a forwarder, leaving one level of indirection behind.
    // Snapshot the field-proxy accessors *before* any inlining. A field accessor
    // is a thin field access from the start, so this set is exactly the generated
    // proxies — never a user method that merely *becomes* thin once its own body
    // is inlined (that is the pitfall a post-inlining scan falls into).
    let field_proxies: Vec<Entry<Method>> = module
        .all_methods()
        .into_iter()
        .filter(|m| field_accessor_target(m).is_some())
        .collect();

    let mut redirected = inline_delegate_dispatch(module);
    redirected += inline_thin_forwarders(module);
    // Sweep the field proxies now left dead by the inlining above. (Reference-proxy
    // forwarders live on injected types and are swept with those types by the
    // HaoObf protector's scaffolding removal, so they need no per-method pass.)
    // Counted toward progress so the engine re-runs while still simplifying.
    redirected += remove_dead_field_proxies(module, &field_proxies);
    redirected
}

/// Rewrites calls to thin forwarders (static or non-virtual instance) back to the
/// direct call they forward to. Returns how many call sites were redirected.
#[allow(clippy::mutable_key_type)] // `Entry` keys hash/compare by pointer identity, so interior mutability is irrelevant here.
fn inline_thin_forwarders(module: &Module) -> usize {
    // The method set is walked twice below (to find forwarders, then to redirect
    // their callers); build it once rather than rebuilding the whole Vec each time.
    let methods = module.all_methods();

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
    for method in &methods {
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
                let Some(opcode) = redirected_opcode(insn.opcode, *inner, target) else {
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

/// The opcode a call site `site` (`call`/`callvirt` of a forwarder) becomes
/// when redirected to the forwarder's inner instruction `inner` on `target`,
/// or `None` when no single instruction keeps the call's behaviour.
///
/// A `callvirt` site null-checks the receiver before the forwarder runs; a
/// forwarder that reaches its target with `call` doesn't, so the site keeps
/// `callvirt` — which is only the same call when the target can't be
/// overridden (an in-module non-virtual method); otherwise it is left alone.
fn redirected_opcode(site: OpCode, inner: OpCode, target: &MemberToken) -> Option<OpCode> {
    let instance_target = target.method_sig().is_some_and(|sig| sig.has_this());
    match (site, inner) {
        (OpCode::Callvirt, OpCode::Call) if instance_target => match target {
            MemberToken::Method(method) if !method.get().flags.contains(MethodFlags::Virtual) => {
                Some(OpCode::Callvirt)
            }
            _ => None,
        },
        (_, inner) => Some(inner),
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
/// other special-name methods are never forwarders.
///
/// Leading empty unconditional-jump blocks are skipped first: a folded
/// opaque-field guard leaves a `br`-chain in front of the real body (hao-obf
/// guards every method, proxies included), which would otherwise hide the thin
/// shape.
fn forwarder_target(method: &Entry<Method>) -> Option<(OpCode, MemberToken)> {
    let md = method.get();
    if md.special_name().is_some() {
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

    let blocks = Blocks::from_body(body);
    let mut id = 0usize; // entry block
    for _ in 0..=blocks.blocks.len() {
        let block = blocks.blocks.get(id)?;
        if is_empty_forwarder(block) {
            id = block
                .fall_through
                .or_else(|| block.targets.first().copied())?;
        } else {
            return match_thin_forwarder(&block.instructions, total, md.is_static(), method);
        }
    }
    None // cyclic forwarder chain — not a forwarder
}

/// A block that only forwards control: no real instructions, a single
/// unconditional successor (an empty fall-through, or just a `br`).
fn is_empty_forwarder(block: &crate::engine::blocks::Block) -> bool {
    match block.instructions.as_slice() {
        [] => block.fall_through.is_some() && block.targets.is_empty(),
        [only] => {
            matches!(only.opcode, OpCode::Br | OpCode::Br_S)
                && block.targets.len() == 1
                && block.fall_through.is_none()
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
    for (i, insn) in code.iter().take(total).enumerate() {
        if ldarg_index(insn) != Some(i as u16) {
            return None;
        }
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

/// The argument slot a `ldarg`/`ldarg.N` loads, if the instruction is one.
fn ldarg_index(insn: &Instruction) -> Option<u16> {
    Some(match (insn.opcode, &insn.operand) {
        (OpCode::Ldarg | OpCode::Ldarg_S, Operand::Arg(n)) => *n,
        (OpCode::Ldarg_0, _) => 0,
        (OpCode::Ldarg_1, _) => 1,
        (OpCode::Ldarg_2, _) => 2,
        (OpCode::Ldarg_3, _) => 3,
        _ => return None,
    })
}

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
fn field_accessor_target(method: &Entry<Method>) -> Option<(OpCode, MemberToken)> {
    let md = method.get();
    // Field proxies are always static (an instance accessor takes its receiver as
    // an explicit argument); a special-name method is never a proxy.
    if md.special_name().is_some() || !md.is_static() {
        return None;
    }
    let body = md.body.as_ref()?;
    let nargs = md.signature.params.len();

    let blocks = Blocks::from_body(body);
    let mut id = 0usize; // entry block
    for _ in 0..=blocks.blocks.len() {
        let block = blocks.blocks.get(id)?;
        if is_empty_forwarder(block) {
            id = block
                .fall_through
                .or_else(|| block.targets.first().copied())?;
        } else {
            return match_field_accessor(&block.instructions, nargs);
        }
    }
    None // cyclic chain — not an accessor
}

/// Matches `ldarg.0 … ldarg.(nargs-1); <field op> F; ret`, returning the inner
/// `(field opcode, field token)`. The field op and `nargs` must agree (a getter
/// takes one fewer argument than a setter, an instance accessor one more than the
/// matching static one), and `F` must be an intra-module field.
fn match_field_accessor(code: &[Instruction], nargs: usize) -> Option<(OpCode, MemberToken)> {
    if code.len() != nargs + 2 || code[nargs + 1].opcode != OpCode::Ret {
        return None;
    }
    for (i, insn) in code.iter().take(nargs).enumerate() {
        if ldarg_index(insn) != Some(i as u16) {
            return None;
        }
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
/// Conservative: a candidate is dropped only when **no instruction anywhere** still
/// names it via a method token (`call`/`ldftn`/…) and it is **not the entry
/// point**. Each is a `static`, non-`specialname` method (so never a real property
/// accessor — those carry `SpecialName` and are excluded by
/// [`field_accessor_target`]) with no generic parameters, so removing a dead one
/// disturbs no virtual slot and no live code. One still reached only from another
/// (also dead) proxy is kept this round and swept on a later one.
#[allow(clippy::mutable_key_type)] // `Entry` keys hash/compare by pointer identity.
fn remove_dead_field_proxies(module: &Module, candidates: &[Entry<Method>]) -> usize {
    if candidates.is_empty() {
        return 0;
    }

    // Every method named by a token operand anywhere in the module.
    let mut referenced: HashSet<Entry<Method>> = HashSet::new();
    for m in &module.all_methods() {
        let md = m.get();
        if let Some(body) = md.body.as_ref() {
            for insn in &body.instructions {
                if let Operand::Token(MemberToken::Method(t)) = &insn.operand {
                    referenced.insert(t.clone());
                }
            }
        }
    }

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

/// Rewrites delegate-dispatch call sites (`ldsfld F; <args>; callvirt Invoke`)
/// back to direct `call target`, for every static delegate field `F` bound once
/// to a static method. Returns how many sites were redirected.
#[allow(clippy::mutable_key_type)] // `Entry` keys hash/compare by pointer identity, so interior mutability is irrelevant here.
fn inline_delegate_dispatch(module: &Module) -> usize {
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
            let mut blocks = Blocks::from_body(body);
            let mut here = 0usize;
            for block in &mut blocks.blocks {
                here += rewrite_delegate_calls(&mut block.instructions, &delegates, &caller_type);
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
            while j < code.len() && is_single_push(code[j].opcode) {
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

/// Whether `op` pushes exactly one value and pops nothing (so a run of them
/// between a receiver load and a call is exactly that call's arguments).
fn is_single_push(op: OpCode) -> bool {
    use OpCode::*;
    matches!(
        op,
        Ldnull
            | Ldc_I4_M1
            | Ldc_I4_0
            | Ldc_I4_1
            | Ldc_I4_2
            | Ldc_I4_3
            | Ldc_I4_4
            | Ldc_I4_5
            | Ldc_I4_6
            | Ldc_I4_7
            | Ldc_I4_8
            | Ldc_I4_S
            | Ldc_I4
            | Ldc_I8
            | Ldc_R4
            | Ldc_R8
            | Ldstr
            | Ldarg_0
            | Ldarg_1
            | Ldarg_2
            | Ldarg_3
            | Ldarg
            | Ldarg_S
            | Ldloc_0
            | Ldloc_1
            | Ldloc_2
            | Ldloc_3
            | Ldloc
            | Ldloc_S
            | Ldsfld
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use hao::dotnet::entries::TypeDefOrRef;
    use hao::dotnet::il::Emitter;
    use hao::prelude::well_known::SystemType;
    use hao::prelude::*;

    /// Asserts a method's regenerated body is valid IL (writing the module runs
    /// the IL writer's branch/stack validation).
    fn assert_valid(module: &Module) {
        module
            .write()
            .expect("deobfuscated IL must be writable (valid stack)");
    }

    /// The simple name of the first call in `method`'s body.
    fn first_call_target(method: &Entry<Method>) -> Option<String> {
        method
            .get()
            .body
            .as_ref()?
            .instructions
            .iter()
            .find(|i| i.is_call())
            .and_then(|i| i.callee())
            .map(|t| t.name())
    }

    /// Builds `App.P` with a private static `int F`, a getter proxy
    /// `static int get_0() { return F; }`, and a caller `static int Use() { return
    /// get_0(); }`, returning `(module, use_method)`.
    fn module_with_static_field_getter() -> (Module, Entry<Method>) {
        let mut module = Module::new("App", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let holder = internal_static_class(&mut module);
        let field = holder.add_field(Field::new(
            FieldFlags::Private | FieldFlags::Static,
            "F",
            FieldSig { ty: TypeSig::INT32 },
        ));
        let getter = holder.add_method(
            Method::public_static("get_0", MethodSig::new_static(TypeSig::INT32, vec![]))
                .with_body(Emitter::build({
                    let field = field.clone();
                    move |e| {
                        e.ldsfld(field.clone());
                        e.ret();
                    }
                })),
        );
        let use_m = holder.add_method(
            Method::public_static("Use", MethodSig::new_static(TypeSig::INT32, vec![])).with_body(
                Emitter::build(move |e| {
                    e.call(getter.clone());
                    e.ret();
                }),
            ),
        );
        (module, use_m)
    }

    /// An internal `static class App.P`: no other assembly sees its members.
    fn internal_static_class(module: &mut Module) -> Entry<TypeDef> {
        let holder = module.add_static_class("App", "P").unwrap();
        {
            let mut td = holder.get_mut();
            td.flags = (td.flags & !TypeAttributes::VisibilityMask) | TypeAttributes::NotPublic;
        }
        holder
    }

    /// A public accessor on a public type is API another assembly may call:
    /// its callers here are redirected, but the method stays.
    #[test]
    fn keeps_an_externally_visible_accessor() {
        let (module, use_m) = module_with_static_field_getter();
        let holder = use_m.get().declaring_type.upgrade().unwrap();
        {
            let mut td = holder.get_mut();
            td.flags = (td.flags & !TypeAttributes::VisibilityMask) | TypeAttributes::Public;
        }
        assert!(inline_forwarders(&module) >= 1);
        assert!(method_named(&module, "get_0"), "public API is kept");
        assert_valid(&module);
    }

    fn method_named(module: &Module, name: &str) -> bool {
        module.all_methods().iter().any(|m| m.get().name == name)
    }

    #[test]
    fn inlines_and_removes_static_field_getter() {
        let (module, use_m) = module_with_static_field_getter();
        assert!(inline_forwarders(&module) >= 1);
        // The call became a direct `ldsfld F`.
        let body = use_m.get().body.clone().unwrap();
        assert!(body.instructions.iter().any(|i| i.opcode == OpCode::Ldsfld));
        assert!(!body.instructions.iter().any(|i| i.is_call()));
        // The now-dead getter proxy is gone.
        assert!(!method_named(&module, "get_0"), "dead field proxy removed");
        assert_valid(&module);
    }

    #[test]
    fn inlines_and_removes_static_field_setter() {
        // static void set_0(int v) { F = v; }  caller: set_0(3).
        let mut module = Module::new("App", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let holder = internal_static_class(&mut module);
        let field = holder.add_field(Field::new(
            FieldFlags::Private | FieldFlags::Static,
            "F",
            FieldSig { ty: TypeSig::INT32 },
        ));
        let setter = holder.add_method(
            Method::public_static(
                "set_0",
                MethodSig::new_static(TypeSig::VOID, vec![TypeSig::INT32]),
            )
            .with_body(Emitter::build({
                let field = field.clone();
                move |e| {
                    e.ldarg(0);
                    e.stsfld(field.clone());
                    e.ret();
                }
            })),
        );
        let caller = holder.add_method(
            Method::public_static("Use", MethodSig::new_static(TypeSig::VOID, vec![])).with_body(
                Emitter::build(move |e| {
                    e.ldc_i4(3);
                    e.call(setter.clone());
                    e.ret();
                }),
            ),
        );
        assert!(inline_forwarders(&module) >= 1);
        let body = caller.get().body.clone().unwrap();
        assert!(body.instructions.iter().any(|i| i.opcode == OpCode::Stsfld));
        assert!(!body.instructions.iter().any(|i| i.is_call()));
        assert!(!method_named(&module, "set_0"), "dead field proxy removed");
        assert_valid(&module);
    }

    #[test]
    fn keeps_user_method_that_becomes_a_field_access_after_inlining() {
        // A user method `Wrap()` whose body is `call get_0; ret` becomes
        // `ldsfld F; ret` once the proxy is inlined — but it was *not* a field
        // accessor before inlining, so it must not be mistaken for a proxy and
        // removed, even though it ends up unreferenced.
        let (module, _use_m) = module_with_static_field_getter();
        let holder = module
            .all_types()
            .into_iter()
            .find(|t| t.get().name == "P")
            .unwrap();
        let getter = holder
            .get()
            .methods
            .iter()
            .find(|m| m.get().name == "get_0")
            .unwrap()
            .clone();
        let wrap = holder.add_method(
            Method::public_static("Wrap", MethodSig::new_static(TypeSig::INT32, vec![])).with_body(
                Emitter::build(move |e| {
                    e.call(getter.clone());
                    e.ret();
                }),
            ),
        );
        inline_forwarders(&module);
        assert!(
            method_named(&module, "Wrap"),
            "a method that merely becomes thin is kept"
        );
        let body = wrap.get().body.clone().unwrap();
        assert!(body.instructions.iter().any(|i| i.opcode == OpCode::Ldsfld));
        assert_valid(&module);
    }

    #[test]
    fn inlines_instance_thin_forwarder() {
        // class C { int Target(int a){..}  int Fwd(int a){ return this.Target(a); }
        //           int Caller(int a){ return this.Fwd(a); } }
        let mut module = Module::new("App", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let object = module.corlib_type(SystemType::Object).unwrap();
        let c = module.add_type(TypeDef::new(
            TypeAttributes::Public,
            "App",
            "C",
            Some(object),
        ));

        let target = c.add_method(
            Method::new(
                MethodFlags::Public | MethodFlags::HideBySig,
                "Target",
                MethodSig::new_instance(TypeSig::INT32, vec![TypeSig::INT32]),
            )
            .with_body(Emitter::build(|e| {
                e.ldarg(1);
                e.ret();
            })),
        );
        let fwd = c.add_method(
            Method::new(
                MethodFlags::Public | MethodFlags::HideBySig,
                "Fwd",
                MethodSig::new_instance(TypeSig::INT32, vec![TypeSig::INT32]),
            )
            .with_body(Emitter::build({
                let target = target.clone();
                move |e| {
                    e.ldarg(0); // this
                    e.ldarg(1);
                    e.call(target.clone());
                    e.ret();
                }
            })),
        );
        let caller = c.add_method(
            Method::new(
                MethodFlags::Public | MethodFlags::HideBySig,
                "Caller",
                MethodSig::new_instance(TypeSig::INT32, vec![TypeSig::INT32]),
            )
            .with_body(Emitter::build(move |e| {
                e.ldarg(0);
                e.ldarg(1);
                e.call(fwd.clone());
                e.ret();
            })),
        );

        assert_eq!(inline_forwarders(&module), 1);
        assert_eq!(first_call_target(&caller).as_deref(), Some("Target"));
        assert_valid(&module);
    }

    #[test]
    fn leaves_virtual_forwarder_alone() {
        // A virtual forwarder must not be inlined — redirecting it could change
        // dispatch.
        let mut module = Module::new("App", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let object = module.corlib_type(SystemType::Object).unwrap();
        let c = module.add_type(TypeDef::new(
            TypeAttributes::Public,
            "App",
            "C",
            Some(object),
        ));
        let target = c.add_method(
            Method::new(
                MethodFlags::Public | MethodFlags::HideBySig,
                "Target",
                MethodSig::new_instance(TypeSig::INT32, vec![]),
            )
            .with_body(Emitter::build(|e| {
                e.ldc_i4(1);
                e.ret();
            })),
        );
        let vfwd = c.add_method(
            Method::new(
                MethodFlags::Public | MethodFlags::Virtual | MethodFlags::NewSlot,
                "VFwd",
                MethodSig::new_instance(TypeSig::INT32, vec![]),
            )
            .with_body(Emitter::build(move |e| {
                e.ldarg(0);
                e.call(target.clone());
                e.ret();
            })),
        );
        assert!(forwarder_target(&vfwd).is_none());
        assert_eq!(inline_forwarders(&module), 0);
    }

    #[test]
    fn inlines_static_delegate_dispatch() {
        // A static delegate field bound to a static Target in the cctor, invoked
        // via `ldsfld F; <arg>; callvirt Invoke` — restored to `call Target`.
        let mut module = Module::new("App", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let object = module.corlib_type(SystemType::Object).unwrap();

        // A stand-in delegate type with a 2-arg ctor and an Invoke(int)->int.
        let del = module.add_type(TypeDef::new(
            TypeAttributes::Public,
            "App",
            "D",
            Some(object.clone()),
        ));
        let del_ctor = del.add_method(Method::new_ctor(vec![TypeSig::OBJECT, TypeSig::NATIVE_INT]));
        let invoke = del.add_method(Method::new(
            MethodFlags::Public | MethodFlags::Virtual | MethodFlags::NewSlot,
            "Invoke",
            MethodSig::new_instance(TypeSig::INT32, vec![TypeSig::INT32]),
        ));

        let holder = module.add_static_class("App", "P").unwrap();
        let target = holder.add_method(
            Method::public_static(
                "Target",
                MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]),
            )
            .with_body(Emitter::build(|e| {
                e.ldarg(0);
                e.ret();
            })),
        );
        let field = holder.add_field(Field::new(
            FieldFlags::Private | FieldFlags::Static,
            "d",
            FieldSig {
                ty: TypeSig::class(TypeDefOrRef::TypeDef(del.clone())),
            },
        ));
        // cctor: d = new D(null, &Target);
        holder.add_method(
            Method::new(
                MethodFlags::Private
                    | MethodFlags::Static
                    | MethodFlags::RTSpecialName
                    | MethodFlags::SpecialName,
                ".cctor",
                MethodSig::new_static(TypeSig::VOID, vec![]),
            )
            .with_body(Emitter::build({
                let (target, del_ctor, field) = (target.clone(), del_ctor, field.clone());
                move |e| {
                    e.ldnull();
                    e.emit(Instruction::new(
                        OpCode::Ldftn,
                        Operand::Token(target.clone().into()),
                    ));
                    e.newobj(del_ctor.clone());
                    e.stsfld(field.clone());
                    e.ret();
                }
            })),
        );
        // Caller: return d.Invoke(arg0);
        let caller = holder.add_method(
            Method::public_static(
                "Caller",
                MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]),
            )
            .with_body(Emitter::build({
                let (field, invoke) = (field.clone(), invoke.clone());
                move |e| {
                    e.ldsfld(field.clone());
                    e.ldarg(0);
                    e.callvirt(invoke.clone());
                    e.ret();
                }
            })),
        );

        assert_eq!(inline_forwarders(&module), 1);
        assert_eq!(first_call_target(&caller).as_deref(), Some("Target"));
        // The field load is gone; the call is now static.
        let body = caller.get().body.clone().unwrap();
        assert!(!body.instructions.iter().any(|i| i.opcode == OpCode::Ldsfld));
        assert!(body.instructions.iter().any(|i| i.opcode == OpCode::Call
            && i.callee().map(|t| t.name()).as_deref() == Some("Target")));
        assert_valid(&module);
    }

    #[test]
    fn leaves_non_cctor_delegate_binding_alone() {
        // The same static-delegate shape, but bound in an ordinary static method
        // instead of a `.cctor`. The field is null until `Init` runs, so an
        // `Invoke` before it would throw — the dispatch is not a constant and
        // must not be folded to a direct call.
        let mut module = Module::new("App", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let object = module.corlib_type(SystemType::Object).unwrap();

        let del = module.add_type(TypeDef::new(
            TypeAttributes::Public,
            "App",
            "D",
            Some(object.clone()),
        ));
        let del_ctor = del.add_method(Method::new_ctor(vec![TypeSig::OBJECT, TypeSig::NATIVE_INT]));
        let invoke = del.add_method(Method::new(
            MethodFlags::Public | MethodFlags::Virtual | MethodFlags::NewSlot,
            "Invoke",
            MethodSig::new_instance(TypeSig::INT32, vec![TypeSig::INT32]),
        ));

        let holder = module.add_static_class("App", "P").unwrap();
        let target = holder.add_method(
            Method::public_static(
                "Target",
                MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]),
            )
            .with_body(Emitter::build(|e| {
                e.ldarg(0);
                e.ret();
            })),
        );
        let field = holder.add_field(Field::new(
            FieldFlags::Private | FieldFlags::Static,
            "d",
            FieldSig {
                ty: TypeSig::class(TypeDefOrRef::TypeDef(del.clone())),
            },
        ));
        // A plain static `Init` (not a `.cctor`) binds the delegate.
        holder.add_method(
            Method::public_static("Init", MethodSig::new_static(TypeSig::VOID, vec![])).with_body(
                Emitter::build({
                    let (target, del_ctor, field) = (target.clone(), del_ctor, field.clone());
                    move |e| {
                        e.ldnull();
                        e.emit(Instruction::new(
                            OpCode::Ldftn,
                            Operand::Token(target.clone().into()),
                        ));
                        e.newobj(del_ctor.clone());
                        e.stsfld(field.clone());
                        e.ret();
                    }
                }),
            ),
        );
        let caller = holder.add_method(
            Method::public_static(
                "Caller",
                MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]),
            )
            .with_body(Emitter::build({
                let (field, invoke) = (field.clone(), invoke.clone());
                move |e| {
                    e.ldsfld(field.clone());
                    e.ldarg(0);
                    e.callvirt(invoke.clone());
                    e.ret();
                }
            })),
        );

        assert_eq!(inline_forwarders(&module), 0);
        // The dispatch is untouched: the field load and the Invoke remain.
        let body = caller.get().body.clone().unwrap();
        assert!(body.instructions.iter().any(|i| i.opcode == OpCode::Ldsfld));
        assert!(body
            .instructions
            .iter()
            .any(|i| i.opcode == OpCode::Callvirt
                && i.callee().map(|t| t.name()).as_deref() == Some("Invoke")));
    }
}
