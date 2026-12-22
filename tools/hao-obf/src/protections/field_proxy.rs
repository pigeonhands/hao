//! The field-proxy protection (mild, pure IL).
//!
//! Each eligible `ldfld`/`stfld`/`ldsfld`/`stsfld` is redirected to a generated
//! static get/set proxy method that performs the real field access, so the
//! original site no longer references the field directly; the reference moves
//! into the proxy. This mirrors [`reference_proxy`](super::reference_proxy),
//! which does the same for `call`/`callvirt`.
//!
//! Scope: accesses whose operand is an **intra-module** field
//! ([`MemberToken::Field`]) on a **non-generic** declaring type. Instance
//! accesses (`ldfld`/`stfld`) additionally require that type to be a reference
//! type, so the receiver on the stack is a plain reference (no value-type
//! address cases). External fields (`MemberRef`) and fields on generic types
//! are left unchanged — follow-ups, not correctness gaps.
//!
//! One proxy is generated per (field, access kind) and reused across every site
//! that performs it — the forwarders would otherwise be byte-identical, and a
//! run of identical generated accessors is itself a tell. Each proxy is a
//! `static` method emitted **into the field's own declaring type**, not a shared
//! holder, so it keeps the field's accessibility: a proxy for a private field is
//! a member of the same type and may read/write it. The
//! call site becomes a plain `call` to that static method, and the stack shapes
//! line up: `ldsfld` → `get_N()`; `stsfld v` → `set_N(v)`; `ldfld` (stack
//! `obj`) → `get_N(obj)`; `stfld` (stack `obj, v`) → `set_N(obj, v)`.

use std::collections::HashMap;

use hao::prelude::*;

use crate::pipeline::{Context, Protection};
use crate::Result;

/// The field-proxy protection.
#[derive(Debug, Clone, Default)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct FieldProxy {}

impl FieldProxy {
    /// A field-proxy protection with default settings.
    pub fn new() -> Self {
        Self {}
    }
}

/// Which field access a site performs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Access {
    /// `ldsfld`: push the static field's value.
    LoadStatic,
    /// `stsfld`: pop a value into the static field.
    StoreStatic,
    /// `ldfld`: pop the receiver, push the field's value.
    LoadInstance,
    /// `stfld`: pop the receiver and a value into the field.
    StoreInstance,
}

impl Access {
    fn classify(opcode: OpCode) -> Option<Access> {
        Some(match opcode {
            OpCode::Ldsfld => Access::LoadStatic,
            OpCode::Stsfld => Access::StoreStatic,
            OpCode::Ldfld => Access::LoadInstance,
            OpCode::Stfld => Access::StoreInstance,
            _ => return None,
        })
    }

    fn is_instance(self) -> bool {
        matches!(self, Access::LoadInstance | Access::StoreInstance)
    }

    fn is_load(self) -> bool {
        matches!(self, Access::LoadStatic | Access::LoadInstance)
    }
}

/// A field-access site to redirect.
struct Site {
    method: Entry<Method>,
    index: usize,
    access: Access,
    field: Entry<Field>,
    field_type: TypeSig,
    /// The field's declaring type, where the proxy is emitted.
    declaring: Entry<TypeDef>,
    /// The receiver type for an instance access; `None` for a static access.
    this_type: Option<TypeSig>,
}

impl Protection for FieldProxy {
    fn name(&self) -> &str {
        "field-proxy"
    }

    // `Entry<Field>` keys hash/compare by pointer identity, so their interior
    // mutability (the atomic rid) is irrelevant to the cache map.
    #[allow(clippy::mutable_key_type)]
    fn run(&self, cx: &mut Context<'_>) -> Result<()> {
        // Collect from a snapshot, so injected proxies are never themselves
        // proxied.
        let mut sites = Vec::new();
        for method in cx.target_methods() {
            let md = method.get();
            let Some(body) = md.body.as_ref() else {
                continue;
            };
            for (index, instr) in body.instructions.iter().enumerate() {
                // A prefix (`volatile.`/`unaligned.`/`constrained.`/…) modifies
                // the instruction that follows it. Redirecting a prefixed field
                // access to a `call` would strand the prefix on a `call`, which
                // is invalid IL, so such a site is left untouched.
                if index > 0
                    && body.instructions[index - 1].opcode.flow_control() == FlowControl::Meta
                {
                    continue;
                }
                if let Some(site) = classify(&method, index, instr) {
                    sites.push(site);
                }
            }
        }
        if sites.is_empty() {
            return Ok(());
        }

        // One proxy per (field, access kind), reused across every site that
        // performs that access: all such sites would get a byte-identical
        // forwarder, and a run of identical generated getters is itself an
        // obfuscation tell, so a single shared accessor reads more like ordinary
        // code without making the forwarder any easier to see through.
        let mut proxies: HashMap<(Entry<Field>, Access), Entry<Method>> = HashMap::new();
        let mut next = 0usize;
        for site in sites {
            let proxy = proxies
                .entry((site.field.clone(), site.access))
                .or_insert_with(|| {
                    let proxy = make_proxy(next, &site);
                    next += 1;
                    proxy
                })
                .clone();
            let mut md = site.method.get_mut();
            if let Some(body) = md.body.as_mut() {
                let instr = &mut body.instructions[site.index];
                instr.opcode = OpCode::Call; // the proxy is static
                instr.operand = Operand::Token(proxy.into());
            }
        }
        Ok(())
    }
}

/// Classifies an instruction as a proxyable field access, if eligible.
fn classify(caller: &Entry<Method>, index: usize, instr: &Instruction) -> Option<Site> {
    let access = Access::classify(instr.opcode)?;
    let Operand::Token(MemberToken::Field(field)) = &instr.operand else {
        return None; // only intra-module field defs
    };
    let (field_type, is_static, is_initonly, declaring) = {
        let f = field.get();
        (
            f.signature.ty.clone(),
            f.is_static(),
            f.flags.contains(FieldFlags::InitOnly),
            f.declaring_type.upgrade()?,
        )
    };
    // Store-proxying a readonly (`initonly`) field is unverifiable: a setter
    // method outside the field's declaring type's ctor/cctor cannot legally
    // `stfld`/`stsfld` it (and NativeAOT / the JIT may treat a readonly static as
    // a constant). Leave its stores un-proxied; loads are still fine.
    if is_initonly && matches!(access, Access::StoreStatic | Access::StoreInstance) {
        return None;
    }
    // A generic declaring type would need an instantiated call site; skip it so
    // the replacement stays a plain `call`.
    if !declaring.get().generic_params.is_empty() {
        return None;
    }

    let this_type = if access.is_instance() {
        // Instance access: an instance field on a reference type, so the
        // receiver on the stack is a plain reference.
        if is_static || declaring.get().is_value_type() {
            return None;
        }
        Some(TypeSig::class(TypeDefOrRef::TypeDef(declaring.clone())))
    } else {
        // Static access: the field must be static.
        if !is_static {
            return None;
        }
        None
    };

    Some(Site {
        method: caller.clone(),
        index,
        access,
        field: field.clone(),
        field_type,
        declaring,
        this_type,
    })
}

/// Builds the static get/set proxy for `site`, emitted into the field's own
/// declaring type so it keeps the field's accessibility.
fn make_proxy(n: usize, site: &Site) -> Entry<Method> {
    let field = site.field.clone();
    let access = site.access;

    // Parameters: [this?] [value?]. A load of an instance field takes the
    // receiver; a store takes the receiver (if instance) then the value.
    let mut params = Vec::new();
    if let Some(this) = &site.this_type {
        params.push(this.clone());
    }
    if !access.is_load() {
        params.push(site.field_type.clone());
    }

    let ret = if access.is_load() {
        site.field_type.clone()
    } else {
        TypeSig::VOID
    };
    let sig = MethodSig::new_static(ret, params.clone());

    let body = Emitter::build(move |e| {
        for i in 0..params.len() {
            e.ldarg(i as u16);
        }
        match access {
            Access::LoadStatic => {
                e.ldsfld(field);
            }
            Access::StoreStatic => {
                e.stsfld(field);
            }
            Access::LoadInstance => {
                e.ldfld(field);
            }
            Access::StoreInstance => {
                e.stfld(field);
            }
        }
        e.ret();
    });

    let prefix = if access.is_load() { "get" } else { "set" };
    site.declaring
        .add_method(Method::public_static(format!("{prefix}_{n}"), sig).with_body(body))
}
