//! The reference-proxy protection (mild, pure IL).
//!
//! Each eligible `call`/`callvirt` is redirected to a generated static forwarder
//! method that performs the real call, so the original call site no longer
//! references the target directly; the reference moves into the forwarder.
//!
//! Scope: static `call`s to any method/member-ref; **instance** `call`s /
//! `callvirt`s to intra-module methods whose declaring type is a reference type
//! (so `this` is a reference — no `constrained.`/value-type cases); and
//! **`newobj`** of an intra-module reference-type constructor, forwarded through
//! a static method that performs the allocation and returns the object. The
//! forwarder keeps the original opcode internally, preserving virtual dispatch.
//!
//! Two [`ProxyMode`]s shape the forwarder body:
//! - [`Forwarder`](ProxyMode::Forwarder): a direct `ldarg…; call target; ret`.
//! - [`Delegate`](ProxyMode::Delegate): for **static** targets, the call is hidden
//!   behind a generated delegate type. A static delegate field is bound once in
//!   a `.cctor` (`ldnull; ldftn target; newobj Delegate::.ctor`), and the
//!   forwarder invokes through it (`ldsfld field; ldarg…; callvirt Invoke`).
//!   There is no direct token reference to the target anywhere in the
//!   forwarder, so the generic `ldarg…; call; ret` recogniser a deobfuscator
//!   uses to inline the plain forwarder does not match. Instance targets fall
//!   back to the plain forwarder.
//!
//! Still left unchanged — follow-ups, not correctness gaps:
//! - Generic-instance (`MethodSpec`) calls: the operand's signature is the
//!   *open* generic method signature (method-variable types), which a plain
//!   static forwarder can't soundly re-type without itself being generic.
//! - `constrained.` / value-type instance calls: `this` is a managed pointer
//!   (`&T`), so a by-value forwarder parameter wouldn't round-trip.
//! - Vararg and external instance targets.

use crate::pipeline::{Context, Protection};
use crate::Result;
use hao::prelude::well_known::SystemType;
use hao::prelude::*;

/// The type that holds generated forwarder methods.
const PROXY_TYPE: &str = "HaoProxies";

/// How a reference proxy hides a call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
pub enum ProxyMode {
    /// A direct forwarder (`ldarg…; call target; ret`). Lighter, but a plain
    /// forwarder is trivially inlined by a naive deobfuscator (the target token
    /// still sits in the forwarder body).
    Forwarder,
    /// Route static targets through a delegate field invoked via `Invoke`
    /// (see [module docs](self)); instance targets fall back to a plain
    /// forwarder. The default: no direct target token remains in a static
    /// target's forwarder, so the generic `ldarg…; call; ret` inliner does not
    /// match it.
    #[default]
    Delegate,
}

/// The reference-proxy protection.
#[derive(Debug, Clone, Default)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct ReferenceProxy {
    /// How the forwarder hides the call.
    pub mode: ProxyMode,
}

impl ReferenceProxy {
    /// A reference-proxy protection with default settings ([`ProxyMode::Delegate`]).
    pub fn new() -> Self {
        Self::default()
    }
}

/// A call site to redirect.
struct Site {
    method: Entry<Method>,
    index: usize,
    /// The original opcode (`Call`/`Callvirt`/`Newobj`), kept inside the
    /// forwarder so virtual dispatch and allocation semantics are preserved.
    opcode: OpCode,
    target: MemberToken,
    /// The forwarder's parameter types, in order (a `this` receiver prepended
    /// for an instance call; just the constructor arguments for a `newobj`).
    params: Vec<TypeSig>,
    /// The forwarder's return type (the call's return, or the constructed type
    /// for a `newobj`).
    return_type: TypeSig,
}

impl Protection for ReferenceProxy {
    fn name(&self) -> &str {
        "reference-proxy"
    }

    fn run(&self, cx: &mut Context<'_>) -> Result<()> {
        // Collect from a snapshot, so injected forwarders are never proxied.
        let mut sites = Vec::new();
        for method in cx.target_methods() {
            let md = method.get();
            let Some(body) = md.body.as_ref() else {
                continue;
            };
            for (index, instr) in body.instructions.iter().enumerate() {
                if let Some(site) = classify(&method, index, instr) {
                    sites.push(site);
                }
            }
        }
        if sites.is_empty() {
            return Ok(());
        }

        let proxy_type = cx.module.add_static_class("", PROXY_TYPE)?;
        // Delegate fields to bind in the proxy type's .cctor (Delegate mode).
        let mut bindings: Vec<Binding> = Vec::new();

        for (n, site) in sites.into_iter().enumerate() {
            // Delegate mode hides static targets behind a delegate; instance
            // targets (virtual dispatch, no cctor receiver) use the forwarder.
            let forwarder = if self.mode == ProxyMode::Delegate && is_static_call(&site) {
                let sig = MethodSig::new_static(site.return_type.clone(), site.params.clone());
                let deleg = make_delegate(cx.module, n, &sig)?;
                let field = proxy_type.add_field(Field::new(
                    FieldFlags::Public | FieldFlags::Static,
                    format!("d_{n}"),
                    FieldSig {
                        ty: deleg.sig.clone(),
                    },
                ));
                bindings.push(Binding {
                    target: site.target.clone(),
                    ctor: deleg.ctor,
                    field: field.clone(),
                });
                make_delegate_forwarder(&proxy_type, n, &site, field, deleg.invoke)
            } else {
                make_forwarder(&proxy_type, n, &site)
            };
            let mut md = site.method.get_mut();
            if let Some(body) = md.body.as_mut() {
                let instr = &mut body.instructions[site.index];
                instr.opcode = OpCode::Call; // the forwarder is static
                instr.operand = Operand::Token(forwarder.into());
            }
        }

        if !bindings.is_empty() {
            let body = Emitter::build(move |e| {
                for b in &bindings {
                    e.ldnull();
                    e.emit(Instruction::new(
                        OpCode::Ldftn,
                        Operand::Token(b.target.clone()),
                    ));
                    e.emit(Instruction::newobj(b.ctor.clone()));
                    e.stsfld(b.field.clone());
                }
                e.ret();
            });
            proxy_type.add_method(Method::new_cctor().with_body(body));
        }
        Ok(())
    }
}

/// A delegate field to bind once in the proxy type's `.cctor`.
struct Binding {
    target: MemberToken,
    ctor: Entry<Method>,
    field: Entry<Field>,
}

/// A generated delegate type for one static target.
struct Delegate {
    /// The delegate type as a signature (for the field / `castclass`).
    sig: TypeSig,
    /// `Delegate::.ctor(object, native int)` (runtime-implemented).
    ctor: Entry<Method>,
    /// `Delegate::Invoke(params) -> ret` (runtime-implemented).
    invoke: Entry<Method>,
}

/// Emits a delegate type `HaoDelegate_N : MulticastDelegate` whose `Invoke`
/// matches `sig` (a static target's `(ret, params)`), with the runtime-provided
/// `.ctor(object, native int)` / `Invoke`. The delegate is bound to the target
/// as an open delegate over the static method (null receiver).
fn make_delegate(module: &mut Module, n: usize, sig: &MethodSig) -> Result<Delegate> {
    let multicast = module.corlib_type(SystemType::MulticastDelegate)?;
    let nint = TypeSig::Primitive(PrimitiveType::I);
    let deleg = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Sealed,
        "",
        format!("HaoDelegate_{n}"),
        Some(multicast),
    ));

    let mut ctor = Method::new(
        MethodFlags::Public
            | MethodFlags::HideBySig
            | MethodFlags::SpecialName
            | MethodFlags::RTSpecialName,
        ".ctor",
        MethodSig::new_instance(TypeSig::VOID, vec![TypeSig::OBJECT, nint]),
    );
    ctor.impl_flags = MethodImplFlags::Runtime;
    let ctor = deleg.add_method(ctor);

    let mut invoke = Method::new(
        MethodFlags::Public | MethodFlags::HideBySig | MethodFlags::Virtual | MethodFlags::NewSlot,
        "Invoke",
        MethodSig::new_instance(sig.ret.clone(), sig.params.clone()),
    );
    invoke.impl_flags = MethodImplFlags::Runtime;
    let invoke = deleg.add_method(invoke);

    Ok(Delegate {
        sig: TypeSig::class(TypeDefOrRef::TypeDef(deleg)),
        ctor,
        invoke,
    })
}

/// Builds the static forwarder `proxy_N(args) -> ret { field.Invoke(args); }`
/// for a static target routed through its delegate `field`.
fn make_delegate_forwarder(
    proxy_type: &Entry<TypeDef>,
    n: usize,
    site: &Site,
    field: Entry<Field>,
    invoke: Entry<Method>,
) -> Entry<Method> {
    let params = site.params.clone();
    let sig = MethodSig::new_static(site.return_type.clone(), params.clone());
    let body = Emitter::build(move |e| {
        e.ldsfld(field);
        for i in 0..params.len() {
            e.ldarg(i as u16);
        }
        e.callvirt(invoke);
        e.ret();
    });
    proxy_type.add_method(Method::public_static(format!("proxy_{n}"), sig).with_body(body))
}

/// Whether a site is a plain static `call` (no receiver) — the only shape the
/// `Delegate` mode hides behind a delegate field. Instance calls (virtual
/// dispatch) and `newobj` use the direct forwarder instead.
fn is_static_call(site: &Site) -> bool {
    site.opcode == OpCode::Call && site.target.method_sig().is_some_and(|sig| !sig.has_this())
}

/// Classifies an instruction as a proxyable call site, if eligible.
fn classify(caller: &Entry<Method>, index: usize, instr: &Instruction) -> Option<Site> {
    if !matches!(
        instr.opcode,
        OpCode::Call | OpCode::Callvirt | OpCode::Newobj
    ) {
        return None;
    }
    let Operand::Token(token) = &instr.operand else {
        return None;
    };
    // Generic-instance calls carry an open generic signature — not soundly
    // forwardable through a non-generic static method (see module docs).
    if matches!(token, MemberToken::MethodSpec(_)) {
        return None;
    }
    let sig = token.method_sig()?;
    if !sig.varargs.is_empty() {
        return None;
    }
    // A forwarder lives in its own top-level type, so it can only reach targets
    // accessible from an unrelated type in this assembly. Skip intra-module
    // methods/ctors that are private/protected or nested in an inaccessible type
    // — forwarding one would raise `MethodAccessException` at runtime. (External
    // `MemberRef`s are already accessible, or the input would not have compiled.)
    if let MemberToken::Method(m) = token {
        if !target_accessible(m) {
            return None;
        }
    }

    let (params, return_type) = if instr.opcode == OpCode::Newobj {
        // `newobj ctor`: forward through `ctor_args -> NewType`. Only
        // intra-module reference-type constructors (the allocation is what the
        // forwarder reproduces; `this` is not a passed argument).
        let MemberToken::Method(m) = token else {
            return None;
        };
        let md = m.get();
        if !md.is_ctor() {
            return None;
        }
        let declaring = md.declaring_type.upgrade()?;
        if declaring.get().is_value_type() {
            return None;
        }
        let created = TypeSig::class(TypeDefOrRef::TypeDef(declaring));
        (sig.params.clone(), created)
    } else if sig.has_this() {
        // Instance call: only intra-module methods on a reference type.
        let MemberToken::Method(m) = token else {
            return None;
        };
        let md = m.get();
        if md.special_name().is_some() {
            // A constructor (`.ctor`/`.cctor`) is never an instance forwarder.
            return None;
        }
        let declaring = md.declaring_type.upgrade()?;
        if declaring.get().is_value_type() {
            return None;
        }
        let this = TypeSig::class(TypeDefOrRef::TypeDef(declaring));
        let mut params = Vec::with_capacity(sig.params.len() + 1);
        params.push(this);
        params.extend(sig.params.iter().cloned());
        (params, sig.ret.clone())
    } else {
        // Static call: any method / member-ref, but `callvirt` is invalid.
        if instr.opcode != OpCode::Call {
            return None;
        }
        if !matches!(token, MemberToken::Method(_) | MemberToken::MemberRef(_)) {
            return None;
        }
        (sig.params.clone(), sig.ret.clone())
    };

    // The forwarder is a non-generic static method, so neither its receiver,
    // parameters nor return may be open generic — a type variable (`!0`/`!!0`)
    // or an uninstantiated generic type (e.g. the receiver of a method on an
    // in-module `Container`1`) has no meaning in the forwarder's context and
    // would produce unverifiable IL. Skip such targets.
    if is_open_generic(&return_type) || params.iter().any(is_open_generic) {
        return None;
    }

    Some(Site {
        method: caller.clone(),
        index,
        opcode: instr.opcode,
        target: token.clone(),
        params,
        return_type,
    })
}

/// Whether a type is open generic: a type variable, or built over one — directly
/// or nested — or an uninstantiated in-module generic type definition (used
/// without supplying its type arguments).
fn is_open_generic(t: &TypeSig) -> bool {
    match t {
        TypeSig::Var(_) | TypeSig::MVar(_) => true,
        TypeSig::Ptr(inner)
        | TypeSig::ByRef(inner)
        | TypeSig::Pinned(inner)
        | TypeSig::SzArray(inner) => is_open_generic(inner),
        TypeSig::Array { element, .. } => is_open_generic(element),
        TypeSig::GenericInst { generic, args } => {
            is_open_generic(generic) || args.iter().any(is_open_generic)
        }
        TypeSig::Modified { ty, .. } => is_open_generic(ty),
        TypeSig::Class(TypeDefOrRef::TypeDef(td))
        | TypeSig::ValueType(TypeDefOrRef::TypeDef(td)) => !td.get().generic_params.is_empty(),
        TypeSig::Primitive(_) | TypeSig::Class(_) | TypeSig::ValueType(_) | TypeSig::FnPtr(_) => {
            false
        }
    }
}

/// Whether an intra-module method (or constructor) can be called from an
/// unrelated top-level type in the same assembly — the forwarder's vantage.
/// Both the method's own access and every enclosing type's visibility must
/// permit same-assembly, non-nested access.
fn target_accessible(m: &Entry<Method>) -> bool {
    let md = m.get();
    let access = md.flags & MethodFlags::MemberAccessMask;
    let method_ok = access == MethodFlags::Public
        || access == MethodFlags::Assem
        || access == MethodFlags::FamORAssem;
    if !method_ok {
        return false;
    }
    match md.declaring_type.upgrade() {
        Some(ty) => type_accessible_same_assembly(&ty),
        None => false,
    }
}

/// Whether `ty` and all its enclosing types are reachable from an unrelated
/// top-level type in the same assembly (public, internal, or nested
/// public/assembly/family-or-assembly — not nested-private or family-only).
fn type_accessible_same_assembly(ty: &Entry<TypeDef>) -> bool {
    let mut cur = ty.clone();
    loop {
        let (vis, parent) = {
            let t = cur.get();
            (
                t.flags & TypeAttributes::VisibilityMask,
                t.declaring_type.upgrade(),
            )
        };
        let ok = vis == TypeAttributes::NotPublic
            || vis == TypeAttributes::Public
            || vis == TypeAttributes::NestedPublic
            || vis == TypeAttributes::NestedAssembly
            || vis == TypeAttributes::NestedFamORAssem;
        if !ok {
            return false;
        }
        match parent {
            Some(p) => cur = p,
            None => return true,
        }
    }
}

/// Builds the static forwarder `proxy_N(args) -> ret { <opcode> target(...); }`.
/// For a `newobj` site the inner opcode allocates and the forwarder returns the
/// new object; for an instance call the first parameter is the receiver.
fn make_forwarder(proxy_type: &Entry<TypeDef>, n: usize, site: &Site) -> Entry<Method> {
    let params = site.params.clone();
    let forwarder_sig = MethodSig::new_static(site.return_type.clone(), params.clone());
    let inner_opcode = site.opcode;
    let target = site.target.clone();
    let body = Emitter::build(move |e| {
        for i in 0..params.len() {
            e.ldarg(i as u16);
        }
        match inner_opcode {
            OpCode::Newobj => e.newobj(target),
            OpCode::Callvirt => e.callvirt(target),
            _ => e.call(target),
        };
        e.ret();
    });
    proxy_type
        .add_method(Method::public_static(format!("proxy_{n}"), forwarder_sig).with_body(body))
}
