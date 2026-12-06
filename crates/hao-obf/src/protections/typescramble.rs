//! The TypeScramble protection.
//!
//! Rewrites a static method's class-typed parameters and return type into method
//! generic parameters, and rewrites every call site to a `MethodSpec` that
//! supplies the original concrete types. Signatures become opaque (`!!0`, `!!1`,
//! …) while behaviour is unchanged — the method is only ever instantiated with
//! the original types.
//!
//! First-cut scope (correctness over coverage): only **static**, non-generic,
//! non-special, non-virtual, non-P/Invoke methods that are not the entry point,
//! and only **reference (`class`) types** in the signature are scrambled (so
//! `this`/argument uses stay valid at the single instantiation). Value types,
//! primitives (incl. `string`/`object`), arrays, locals and body-internal type
//! references are left alone — follow-ups, not correctness gaps. The output is
//! intentionally unverifiable but runs on CoreCLR (full trust JITs each
//! instantiation).

use crate::pipeline::{Context, Protection};
use crate::Result;
use hao::prelude::*;

/// The TypeScramble protection.
#[derive(Debug, Clone, Default)]
pub struct TypeScramble {
    _private: (),
}

impl TypeScramble {
    /// A TypeScramble protection with default settings.
    pub fn new() -> Self {
        Self::default()
    }
}

impl Protection for TypeScramble {
    fn name(&self) -> &str {
        "typescramble"
    }

    fn run(&self, cx: &mut Context<'_>) -> Result<()> {
        let methods = cx.module.all_methods();
        let entry = cx.module.entry_point.clone();

        // Scramble each eligible method; remember its method-spec.
        let mut scrambled: Vec<(Entry<Method>, Entry<MethodSpec>)> = Vec::new();
        for method in &methods {
            if entry.as_ref().is_some_and(|e| Entry::ptr_eq(e, method)) {
                continue;
            }
            if let Some(spec) = scramble_method(cx.module, method) {
                scrambled.push((method.clone(), spec));
            }
        }
        if scrambled.is_empty() {
            return Ok(());
        }

        // Rewrite every call site that targets a scrambled method to its spec.
        for caller in &methods {
            let mut md = caller.get_mut();
            let Some(body) = md.body.as_mut() else {
                continue;
            };
            for instr in body.instructions.iter_mut() {
                let Operand::Token(MemberToken::Method(target)) = &instr.operand else {
                    continue;
                };
                if let Some((_, spec)) = scrambled.iter().find(|(m, _)| Entry::ptr_eq(m, target)) {
                    instr.operand = Operand::Token(MemberToken::MethodSpec(spec.clone()));
                }
            }
        }
        Ok(())
    }
}

/// Scrambles one method if eligible, returning the method-spec that re-supplies
/// the original types; `None` if it is not a candidate.
fn scramble_method(module: &mut Module, method: &Entry<Method>) -> Option<Entry<MethodSpec>> {
    // Compute the scramble plan from a read borrow, then apply it.
    let (order, new_ret, new_params) = {
        let md = method.get();
        if md.body.is_none() || md.impl_map.is_some() || !md.generic_params.is_empty() {
            return None;
        }
        if !md.is_static() || md.flags.contains(MethodFlags::Virtual) {
            return None;
        }
        if md
            .flags
            .intersects(MethodFlags::SpecialName | MethodFlags::RTSpecialName)
        {
            return None;
        }

        // Distinct class types in the signature, in first-seen order.
        let mut order: Vec<TypeSig> = Vec::new();
        let mut note = |t: &TypeSig| {
            if matches!(t, TypeSig::Class(_)) && !order.contains(t) {
                order.push(t.clone());
            }
        };
        note(&md.signature.ret);
        for p in &md.signature.params {
            note(p);
        }
        if order.is_empty() {
            return None;
        }

        let to_var = |t: &TypeSig| -> TypeSig {
            match order.iter().position(|x| x == t) {
                Some(i) => TypeSig::MVar(i as u32),
                None => t.clone(),
            }
        };
        let new_ret = to_var(&md.signature.ret);
        let new_params = md.signature.params.iter().map(&to_var).collect::<Vec<_>>();
        (order, new_ret, new_params)
    };

    let count = order.len() as u32;
    {
        let mut md = method.get_mut();
        md.signature.ret = new_ret;
        md.signature.params = new_params;
        md.signature.flags |= SignatureFlags::GENERIC;
        md.signature.generic_param_count = count;
        md.generic_params = (0..count)
            .map(|i| {
                Entry::new(GenericParam {
                    number: i as u16,
                    flags: Default::default(),
                    name: format!("koi{i}"),
                    constraints: Vec::new(),
                    custom_attributes: Vec::new(),
                })
            })
            .collect();
    }

    let spec = Entry::new(MethodSpec {
        method: MethodDefOrRef::Method(method.clone()),
        instantiation: order,
        custom_attributes: Vec::new(),
    });
    module.method_specs.push(spec.clone());
    Some(spec)
}
