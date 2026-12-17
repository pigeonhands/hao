//! Reverse of reference-proxy / call-indirection protection (hao-obf's and any
//! equivalent thin forwarder or delegate dispatcher).
//!
//! Three shapes are restored to direct calls:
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
//!
//! Each is behaviour-preserving: a method (or delegate) that does nothing but
//! forward its arguments to one call is semantically equal to that call, so
//! redirecting its callers is sound (the forwarder is simply left unused). Only
//! non-virtual forwarders are recognized, so no virtual dispatch is lost.

use std::collections::{HashMap, HashSet};

use crate::engine::blocks::Blocks;
use hao::dotnet::entries::{Entry, Field, Method};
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
    let mut redirected = inline_delegate_dispatch(module);
    redirected += inline_thin_forwarders(module);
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
        .filter_map(|m| forwarder_target(m).map(|t| (m.clone(), t)))
        .collect();
    if forwarders.is_empty() {
        return 0;
    }

    let mut inlined = 0usize;
    for method in &methods {
        method.edit_body(|body| {
            for insn in &mut body.instructions {
                // A forwarder is always non-virtual, so a `callvirt` to one is
                // equivalent to a `call` — both call sites can be redirected.
                if !matches!(insn.opcode, OpCode::Call | OpCode::Callvirt) {
                    continue;
                }
                let Operand::Token(MemberToken::Method(callee)) = &insn.operand else {
                    continue;
                };
                if let Some((op, target)) = forwarders.get(callee) {
                    insn.opcode = *op;
                    insn.operand = Operand::Token(target.clone());
                    inlined += 1;
                }
            }
        });
    }
    inlined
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
        method.edit_body(|body| {
            let mut blocks = Blocks::from_body(body);
            let mut here = 0usize;
            for block in &mut blocks.blocks {
                here += rewrite_delegate_calls(&mut block.instructions, &delegates);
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
