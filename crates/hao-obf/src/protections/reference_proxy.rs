//! The reference-proxy protection (mild, pure IL).
//!
//! Each eligible `call`/`callvirt` is redirected to a generated static forwarder
//! method that performs the real call, so the original call site no longer
//! references the target directly; the reference moves into the forwarder.
//!
//! Scope: static `call`s to any method/member-ref, and **instance** `call`s /
//! `callvirt`s to intra-module methods whose declaring type is a reference type
//! (so `this` is a reference — no `constrained.`/value-type cases). The
//! forwarder keeps the original opcode internally, preserving virtual dispatch.
//! Constructors, generic-instance (`MethodSpec`), vararg and external instance
//! targets are left unchanged — follow-ups, not correctness gaps.
//!
//! Two [`Mode`]s shape the forwarder body:
//! - [`Forwarder`](Mode::Forwarder): a direct `ldarg…; call target; ret`.
//! - [`Delegate`](Mode::Delegate): for **static** targets, the call is hidden
//!   behind a generated delegate type. A static delegate field is bound once in
//!   a `.cctor` (`ldnull; ldftn target; newobj Delegate::.ctor`), and the
//!   forwarder invokes through it (`ldsfld field; ldarg…; callvirt Invoke`).
//!   There is no direct token reference to the target anywhere in the
//!   forwarder, so the generic `ldarg…; call; ret` recogniser a deobfuscator
//!   uses to inline the plain forwarder does not match. Instance targets fall
//!   back to the plain forwarder.

use crate::pipeline::{Context, Protection};
use crate::Result;
use hao::prelude::well_known::SystemType;
use hao::prelude::*;

/// The type that holds generated forwarder methods.
const PROXY_TYPE: &str = "HaoProxies";

/// How a reference proxy hides a call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
pub enum Mode {
    /// A direct forwarder (`ldarg…; call target; ret`). The default.
    #[default]
    Forwarder,
    /// Route static targets through a delegate field invoked via `Invoke`
    /// (see [module docs](self)); instance targets use a plain forwarder.
    Delegate,
}

/// The reference-proxy protection.
#[derive(Debug, Clone, Default)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct ReferenceProxy {
    /// How the forwarder hides the call.
    pub mode: Mode,
}

impl ReferenceProxy {
    /// A reference-proxy protection with default settings ([`Mode::Forwarder`]).
    pub fn new() -> Self {
        Self::default()
    }
}

/// A call site to redirect.
struct Site {
    method: Entry<Method>,
    index: usize,
    /// The original opcode (`Call` or `Callvirt`), kept inside the forwarder.
    opcode: OpCode,
    target: MemberToken,
    signature: MethodSig,
    /// The `this` type for an instance call; `None` for a static call.
    this_type: Option<TypeSig>,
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
            let forwarder = if self.mode == Mode::Delegate && site.this_type.is_none() {
                let deleg = make_delegate(cx.module, n, &site.signature)?;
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
    let params = site.signature.params.clone();
    let sig = MethodSig::new_static(site.signature.ret.clone(), params.clone());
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

/// Classifies an instruction as a proxyable call site, if eligible.
fn classify(caller: &Entry<Method>, index: usize, instr: &Instruction) -> Option<Site> {
    if !matches!(instr.opcode, OpCode::Call | OpCode::Callvirt) {
        return None;
    }
    let Operand::Token(token) = &instr.operand else {
        return None;
    };
    let sig = token.method_sig()?;
    if !sig.varargs.is_empty() {
        return None;
    }

    let this_type = if sig.has_this() {
        // Instance call: only intra-module methods on a reference type.
        let MemberToken::Method(m) = token else {
            return None;
        };
        let md = m.get();
        if md.special_name().is_some() {
            // A constructor (`.ctor`/`.cctor`) is never a forwarder.
            return None;
        }
        let declaring = md.declaring_type.upgrade()?;
        if declaring.get().is_value_type() {
            return None;
        }
        Some(TypeSig::class(TypeDefOrRef::TypeDef(declaring)))
    } else {
        // Static call: any method / member-ref, but `callvirt` is invalid.
        if instr.opcode != OpCode::Call {
            return None;
        }
        if !matches!(token, MemberToken::Method(_) | MemberToken::MemberRef(_)) {
            return None;
        }
        None
    };

    Some(Site {
        method: caller.clone(),
        index,
        opcode: instr.opcode,
        target: token.clone(),
        signature: sig,
        this_type,
    })
}

/// Builds the static forwarder `proxy_N([this,] args) -> ret { target(...); }`.
fn make_forwarder(proxy_type: &Entry<TypeDef>, n: usize, site: &Site) -> Entry<Method> {
    let mut params = Vec::new();
    if let Some(this) = &site.this_type {
        params.push(this.clone());
    }
    params.extend(site.signature.params.iter().cloned());

    let forwarder_sig = MethodSig::new_static(site.signature.ret.clone(), params.clone());
    let inner_opcode = site.opcode;
    let target = site.target.clone();
    let body = Emitter::build(move |e| {
        for i in 0..params.len() {
            e.ldarg(i as u16);
        }
        e.emit(Instruction::new(inner_opcode, Operand::Token(target)));
        e.ret();
    });
    proxy_type
        .add_method(Method::public_static(format!("proxy_{n}"), forwarder_sig).with_body(body))
}
