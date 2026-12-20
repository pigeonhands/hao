//! The TypeScramble protection.
//!
//! Rewrites concrete types in a method's signature into method generic
//! parameters (`!!0`, `!!1`, …) and rewrites every call site to a `MethodSpec`
//! that re-supplies the original concrete types. Signatures become opaque while
//! behaviour is unchanged — each method is only ever instantiated with the
//! original types. The output is intentionally unverifiable but runs on CoreCLR
//! (full trust JITs each instantiation).
//!
//! How much is scrambled is set by [`Aggression`]:
//! - [`Conservative`](Aggression::Conservative): **static**, non-generic,
//!   non-special, non-virtual, non-P/Invoke methods that are not the entry point,
//!   and only **reference (`class`) types** in the signature.
//! - [`Moderate`](Aggression::Moderate): also **instance** methods (the implicit
//!   `this`/receiver stays concrete), and **every distinct value type, enum,
//!   primitive and `string`/`object`** in the signature — not just `class`.
//! - [`Aggressive`](Aggression::Aggressive): also genericize body local-variable
//!   types, remapping a caller's own generic params through to a scrambled callee.
//! - [`Max`](Aggression::Max): also genericize eligible type definitions
//!   themselves, rewriting every reference to the original concrete type.
//!
//! Virtual/abstract methods are always skipped (changing a vtable-slot signature
//! would break overrides). Arrays, byrefs and pointers in signatures stay
//! concrete.

mod rewrite;
mod types;

use std::collections::HashMap;

use crate::pipeline::{Context, Protection};
use crate::Result;
use hao::prelude::*;

/// How aggressively [`TypeScramble`] genericizes. Levels are ordered and
/// cumulative — each includes the previous level's transforms — so a transform
/// gates with `self.level >= Aggression::Moderate`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
pub enum Aggression {
    /// Static methods, `class` (reference) params/return only.
    Conservative,
    /// Also instance methods, and every distinct value/enum/primitive/`string`
    /// signature type — not just `class`. The default.
    #[default]
    Moderate,
    /// Also genericize body local-variable types, remapping a caller's generic
    /// params through to a scrambled callee.
    Aggressive,
    /// Also genericize eligible type definitions themselves.
    Max,
}

/// The TypeScramble protection (see [module docs](self)).
#[derive(Debug, Clone, Default)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct TypeScramble {
    /// How aggressively to scramble. Defaults to [`Aggression::Moderate`].
    pub level: Aggression,
}

impl TypeScramble {
    /// A TypeScramble protection at the default ([`Aggression::Moderate`]) level.
    pub fn new() -> Self {
        Self::default()
    }

    /// A TypeScramble protection at `level`.
    pub fn with_level(level: Aggression) -> Self {
        Self { level }
    }
}

impl Protection for TypeScramble {
    fn name(&self) -> &str {
        "typescramble"
    }

    // `Entry<Method>` keys hash/compare by pointer identity, so their interior
    // mutability (the atomic rid) is irrelevant to the map.
    #[allow(clippy::mutable_key_type)]
    fn run(&self, cx: &mut Context<'_>) -> Result<()> {
        // Max: genericize eligible type definitions first and rewrite every
        // reference to the resulting closed instantiation, so the method
        // scrambler below then treats e.g. `Holder<int,string>` as an ordinary
        // (closed) type.
        let gens = if self.level >= Aggression::Max {
            let gens = types::genericize_types(cx.module);
            if !gens.is_empty() {
                rewrite::rewrite_module(cx.module, &gens);
            }
            gens
        } else {
            Vec::new()
        };

        let methods = cx.module.all_methods();
        let entry = cx.module.entry_point.clone();

        // Scramble each eligible method; remember its true-type table (the types
        // its new generic params were instantiated from, in param order). Keyed by
        // handle identity (`Entry` hashes/compares by pointer) so the call-site
        // rewrite below can look a target/caller up in O(1).
        let mut scrambled: HashMap<Entry<Method>, Vec<TypeSig>> = HashMap::new();
        for method in &methods {
            if entry.as_ref().is_some_and(|e| Entry::ptr_eq(e, method)) {
                continue;
            }
            // A method on a genericized type is obfuscated by the type generics
            // already; method-scrambling it too would need its MethodSpec built
            // on the type instantiation (deferred), so leave it alone.
            if types::declared_on_genericized(method, &gens) {
                continue;
            }
            if let Some(order) = scramble_method(method, self.level) {
                scrambled.insert(method.clone(), order);
            }
        }
        if scrambled.is_empty() {
            return Ok(());
        }

        // Rewrite every call site targeting a scrambled method to a MethodSpec
        // re-supplying the callee's original types. When the caller is itself
        // scrambled (Aggressive), a supplied type that is also one of the caller's
        // generic params is passed as that `!!k` instead of the concrete type, so
        // the instantiation lines up with the caller's own signature.
        for caller in &methods {
            let caller_order = scrambled.get(caller).cloned();

            // Build the specs from a read borrow, then apply them under get_mut.
            let rewrites: Vec<(usize, Entry<MethodSpec>)> = {
                let md = caller.get();
                let Some(body) = md.body.as_ref() else {
                    continue;
                };
                let mut rewrites = Vec::new();
                for (i, instr) in body.instructions.iter().enumerate() {
                    let Operand::Token(MemberToken::Method(target)) = &instr.operand else {
                        continue;
                    };
                    let Some(callee_order) = scrambled.get(target) else {
                        continue;
                    };
                    let instantiation =
                        instantiation_for(callee_order, caller_order.as_deref(), self.level);
                    rewrites.push((
                        i,
                        Entry::new(MethodSpec {
                            method: MethodDefOrRef::Method(target.clone()),
                            instantiation,
                            custom_attributes: Vec::new(),
                        }),
                    ));
                }
                rewrites
            };
            if rewrites.is_empty() {
                continue;
            }
            for (_, spec) in &rewrites {
                cx.module.method_specs.push(spec.clone());
            }
            let mut md = caller.get_mut();
            let body = md.body.as_mut().expect("body present (checked above)");
            for (i, spec) in rewrites {
                body.instructions[i].operand = Operand::Token(MemberToken::MethodSpec(spec));
            }
        }
        Ok(())
    }
}

/// The generic arguments a call site supplies for a scrambled callee: the
/// callee's `true_types`, each remapped through the caller's own generics (to
/// the caller's `!!k`) when the caller is scrambled and the level is at least
/// [`Aggression::Aggressive`].
fn instantiation_for(
    callee_order: &[TypeSig],
    caller_order: Option<&[TypeSig]>,
    level: Aggression,
) -> Vec<TypeSig> {
    callee_order
        .iter()
        .map(|t| {
            if level >= Aggression::Aggressive {
                if let Some(co) = caller_order {
                    if let Some(i) = co.iter().position(|x| x == t) {
                        return TypeSig::MVar(i as u32);
                    }
                }
            }
            t.clone()
        })
        .collect()
}

/// Scrambles one method if eligible, returning its `true_types` (original types,
/// in generic-param order, for call sites to re-supply); `None` if not a
/// candidate.
fn scramble_method(method: &Entry<Method>, level: Aggression) -> Option<Vec<TypeSig>> {
    // Compute the scramble plan from a read borrow, then apply it.
    let (order, new_ret, new_params, new_locals) = {
        let md = method.get();
        if md.body.is_none() || md.impl_map.is_some() || !md.generic_params.is_empty() {
            return None;
        }
        // Genericizing rewrites the signature to the GENERIC calling convention.
        // A vararg method (its own convention, plus `__arglist` sentinel params)
        // or any non-default (native) convention cannot be expressed that way, so
        // scrambling it would corrupt the signature. Leave those alone.
        if md.signature.calling_convention != CallingConvention::Default
            || !md.signature.varargs.is_empty()
        {
            return None;
        }
        // Virtual/abstract always skipped (vtable-slot signature must be stable).
        if md.flags.contains(MethodFlags::Virtual) {
            return None;
        }
        // Instance methods only from Moderate up (the receiver stays concrete).
        if !md.is_static() && level < Aggression::Moderate {
            return None;
        }
        if md
            .flags
            .intersects(MethodFlags::SpecialName | MethodFlags::RTSpecialName)
        {
            return None;
        }
        let body = md.body.as_ref().expect("body present (checked above)");

        // Distinct scramblable types, in first-seen order: return, params, then
        // (Aggressive) body locals.
        let mut order: Vec<TypeSig> = Vec::new();
        let mut note = |t: &TypeSig| {
            if scramblable(t, level) && !order.contains(t) {
                order.push(t.clone());
            }
        };
        note(&md.signature.ret);
        for p in &md.signature.params {
            note(p);
        }
        if level >= Aggression::Aggressive {
            for l in &body.locals {
                note(l);
            }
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
        let new_locals = (level >= Aggression::Aggressive)
            .then(|| body.locals.iter().map(&to_var).collect::<Vec<_>>());
        (order, new_ret, new_params, new_locals)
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
        if let Some(locals) = new_locals {
            if let Some(body) = md.body.as_mut() {
                body.locals = locals;
            }
        }
    }
    Some(order)
}

/// Whether a signature type may be turned into a generic parameter at `level`.
///
/// `class` (reference) types always qualify. From [`Aggression::Moderate`],
/// value types, enums, primitives and `string`/`object` do too. `void`, arrays
/// (`T[]`), byrefs, pointers and anything already generic (`!0`/`!!0`) never do —
/// they stay concrete.
pub(super) fn scramblable(t: &TypeSig, level: Aggression) -> bool {
    if *t == TypeSig::VOID {
        return false;
    }
    match t {
        TypeSig::Class(_) => true,
        TypeSig::ValueType(_) | TypeSig::Primitive(_) | TypeSig::GenericInst { .. } => {
            level >= Aggression::Moderate
        }
        // SzArray, Array, ByRef, Ptr, Var, MVar, FnPtr, … stay concrete.
        _ => false,
    }
}
