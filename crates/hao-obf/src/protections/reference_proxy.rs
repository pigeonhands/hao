//! The reference-proxy protection (mild, pure IL).
//!
//! Each direct `call` to a static method is redirected to a generated forwarder
//! method that performs the real call. The original call site no longer
//! references the target directly; the reference moves into the forwarder.
//!
//! First-cut scope: only non-generic static `call`s (opcode `Call`) to ordinary
//! methods or member references are proxied. Instance/virtual calls, `newobj`,
//! `calli`, generic-instance (`MethodSpec`) and vararg targets are left
//! unchanged — follow-ups, not correctness gaps.

use crate::pipeline::{Context, Protection};
use crate::Result;
use hao::prelude::*;

/// The type that holds generated forwarder methods.
const PROXY_TYPE: &str = "HaoProxies";

/// The reference-proxy protection.
#[derive(Debug, Clone, Default)]
pub struct ReferenceProxy {
    _private: (),
}

impl ReferenceProxy {
    /// A reference-proxy protection with default settings.
    pub fn new() -> Self {
        Self::default()
    }
}

/// A call site to redirect: the method holding it, the instruction index, the
/// target token and its (static) signature.
struct Site {
    method: Entry<Method>,
    index: usize,
    target: MemberToken,
    signature: MethodSig,
}

impl Protection for ReferenceProxy {
    fn name(&self) -> &str {
        "reference-proxy"
    }

    fn run(&self, cx: &mut Context<'_>) -> Result<()> {
        // Collect proxyable call sites from a snapshot (so injected forwarders
        // are never themselves proxied).
        let mut sites = Vec::new();
        for method in cx.module.all_methods() {
            let md = method.get();
            let Some(body) = md.body.as_ref() else {
                continue;
            };
            for (index, instr) in body.instructions.iter().enumerate() {
                if instr.opcode != OpCode::Call {
                    continue;
                }
                let Operand::Token(token) = &instr.operand else {
                    continue;
                };
                if !matches!(token, MemberToken::Method(_) | MemberToken::MemberRef(_)) {
                    continue;
                }
                let Some(sig) = token.method_sig() else {
                    continue;
                };
                if sig.has_this() || !sig.varargs.is_empty() {
                    continue;
                }
                sites.push(Site {
                    method: method.clone(),
                    index,
                    target: token.clone(),
                    signature: sig,
                });
            }
        }
        if sites.is_empty() {
            return Ok(());
        }

        let proxy_type = cx.module.add_static_class("", PROXY_TYPE)?;

        for (n, site) in sites.into_iter().enumerate() {
            let forwarder = make_forwarder(&proxy_type, n, &site.target, &site.signature);
            let mut md = site.method.get_mut();
            if let Some(body) = md.body.as_mut() {
                body.instructions[site.index].operand = Operand::Token(forwarder.into());
            }
        }
        Ok(())
    }
}

/// Builds a static forwarder `proxy_N(args) -> ret { return target(args); }`.
fn make_forwarder(
    proxy_type: &Entry<TypeDef>,
    n: usize,
    target: &MemberToken,
    signature: &MethodSig,
) -> Entry<Method> {
    let params = signature.params.clone();
    let forwarder_sig = MethodSig::new_static(signature.ret.clone(), params.clone());
    let target = target.clone();
    let body = Emitter::build(move |e| {
        for i in 0..params.len() {
            e.ldarg(i as u16);
        }
        e.emit(Instruction::call(target));
        e.ret();
    });
    proxy_type
        .add_method(Method::public_static(format!("proxy_{n}"), forwarder_sig).with_body(body))
}
