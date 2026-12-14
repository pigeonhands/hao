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
//! Still left unchanged — follow-ups, not correctness gaps:
//! - Generic-instance (`MethodSpec`) calls: the operand's signature is the
//!   *open* generic method signature (method-variable types), which a plain
//!   static forwarder can't soundly re-type without itself being generic.
//! - `constrained.` / value-type instance calls: `this` is a managed pointer
//!   (`&T`), so a by-value forwarder parameter wouldn't round-trip.
//! - Vararg and external instance targets.

use crate::pipeline::{Context, Protection};
use crate::Result;
use hao::prelude::*;

/// The type that holds generated forwarder methods.
const PROXY_TYPE: &str = "HaoProxies";

/// The reference-proxy protection.
#[derive(Debug, Clone, Default)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct ReferenceProxy {}

impl ReferenceProxy {
    /// A reference-proxy protection with default settings.
    pub fn new() -> Self {
        Self {}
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

        for (n, site) in sites.into_iter().enumerate() {
            let forwarder = make_forwarder(&proxy_type, n, &site);
            let mut md = site.method.get_mut();
            if let Some(body) = md.body.as_mut() {
                let instr = &mut body.instructions[site.index];
                instr.opcode = OpCode::Call; // the forwarder is static
                instr.operand = Operand::Token(forwarder.into());
            }
        }
        Ok(())
    }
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

    Some(Site {
        method: caller.clone(),
        index,
        opcode: instr.opcode,
        target: token.clone(),
        params,
        return_type,
    })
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
