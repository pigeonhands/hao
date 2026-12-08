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
//! - [`Aggressive`](Aggression::Aggressive): also genericize body locals (future).
//! - [`Max`](Aggression::Max): also genericize type definitions (future).
//!
//! Virtual/abstract methods are always skipped (changing a vtable-slot signature
//! would break overrides). Arrays, byrefs and pointers in signatures stay
//! concrete.

use crate::pipeline::{Context, Protection};
use crate::Result;
use hao::prelude::*;

/// How aggressively [`TypeScramble`] genericizes. Levels are ordered and
/// cumulative — each includes the previous level's transforms — so a transform
/// gates with `self.level >= Aggression::Moderate`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub enum Aggression {
    /// Static methods, `class` (reference) params/return only. The safe default.
    #[default]
    Conservative,
    /// Also instance methods, and every distinct value/enum/primitive/`string`
    /// signature type — not just `class`.
    Moderate,
    /// Also genericize body local-variable types (not yet implemented).
    Aggressive,
    /// Also genericize type definitions themselves (not yet implemented).
    Max,
}

/// The TypeScramble protection (see [module docs](self)).
#[derive(Debug, Clone, Default)]
pub struct TypeScramble {
    /// How aggressively to scramble. Defaults to [`Aggression::Conservative`].
    pub level: Aggression,
}

impl TypeScramble {
    /// A TypeScramble protection at the default ([`Aggression::Conservative`]) level.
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

    fn run(&self, cx: &mut Context<'_>) -> Result<()> {
        let methods = cx.module.all_methods();
        let entry = cx.module.entry_point.clone();

        // Scramble each eligible method; remember its method-spec.
        let mut scrambled: Vec<(Entry<Method>, Entry<MethodSpec>)> = Vec::new();
        for method in &methods {
            if entry.as_ref().is_some_and(|e| Entry::ptr_eq(e, method)) {
                continue;
            }
            if let Some(spec) = scramble_method(cx.module, method, self.level) {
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
fn scramble_method(
    module: &mut Module,
    method: &Entry<Method>,
    level: Aggression,
) -> Option<Entry<MethodSpec>> {
    // Compute the scramble plan from a read borrow, then apply it.
    let (order, new_ret, new_params) = {
        let md = method.get();
        if md.body.is_none() || md.impl_map.is_some() || !md.generic_params.is_empty() {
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

        // Distinct scramblable types in the signature, in first-seen order.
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

/// Whether a signature type may be turned into a generic parameter at `level`.
///
/// `class` (reference) types always qualify. From [`Aggression::Moderate`],
/// value types, enums, primitives and `string`/`object` do too. `void`, arrays
/// (`T[]`), byrefs, pointers and anything already generic (`!0`/`!!0`) never do —
/// they stay concrete.
fn scramblable(t: &TypeSig, level: Aggression) -> bool {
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
