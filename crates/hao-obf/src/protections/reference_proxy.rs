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
