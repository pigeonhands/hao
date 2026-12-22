//! Lookups a run repeats on every execution of an instruction, memoized for
//! the run: what a call token names in the BCL catalog, the definition a
//! member reference names, which override a `callvirt` reaches on a receiver
//! type, and what a generic frame's token becomes under its instantiation.
//! The module doesn't change while a run is going on, so each answer holds
//! for the whole run.

use std::collections::{HashMap, HashSet};

use hao::dotnet::entries::{Entry, Field, Method, TypeDef, TypeDefOrRef};
use hao::dotnet::il::{Instruction, MemberToken, Operand};
use hao::dotnet::signature::TypeSig;
use hao::prelude::well_known::WellKnownMethod;

use super::call::field_of;
use super::{callee_method, unmodeled_callee_of, Instantiation, VmReport};
use crate::external::ExternalModules;
use crate::vm_string::VmString;

/// A receiver's type arguments, and the override a `callvirt` reaches under
/// them.
type Override = (Vec<TypeSig>, Option<Entry<Method>>);

/// The memo tables of one run (see the [module docs](self)).
#[derive(Default)]
pub(crate) struct RunCaches {
    well_known: HashMap<MemberToken, Option<WellKnownMethod>>,
    fields: HashMap<MemberToken, Option<Entry<Field>>>,
    methods: HashMap<MemberToken, Option<Entry<Method>>>,
    /// Per receiver type, the override each method token reaches on it
    /// under each set of type arguments (usually none).
    overrides: HashMap<Entry<TypeDef>, HashMap<MemberToken, Vec<Override>>>,
    /// Per object type, whether it is an instance of each type it was
    /// tested against.
    derived: HashMap<Entry<TypeDef>, HashMap<TypeDefOrRef, Option<bool>>>,
    /// Per token, the token it resolves to under each instantiation it was
    /// run under (usually one).
    resolved: HashMap<MemberToken, Vec<(Instantiation, Option<MemberToken>)>>,
    /// Call tokens already recorded in [`VmReport::unmodeled_calls`].
    unmodeled: HashSet<MemberToken>,
    /// The string each `ldstr` literal run so far loads.
    literals: HashMap<String, VmString>,
}

/// The method `external` finds for `token`, when a call of it can be made:
/// it has IL, or is a P/Invoke the extern hook answers for. Any other (an
/// internal call, an abstract method) stays an unmodeled call.
fn external_callee(token: &MemberToken, external: &dyn ExternalModules) -> Option<Entry<Method>> {
    let method = external.method(token)?;
    let callable = {
        let method = method.get();
        method.body.is_some() || method.impl_map.is_some()
    };
    callable.then_some(method)
}

impl RunCaches {
    /// The string an `ldstr` of `text` loads: encoded once, then shared by
    /// every load of the same literal.
    pub(crate) fn literal(&mut self, text: &str) -> VmString {
        if let Some(found) = self.literals.get(text) {
            return found.clone();
        }
        let literal = VmString::from(text);
        self.literals.insert(text.to_owned(), literal.clone());
        literal
    }

    /// [`MemberToken::well_known_method`] of `token`.
    pub(crate) fn well_known_method(&mut self, token: &MemberToken) -> Option<WellKnownMethod> {
        if let Some(found) = self.well_known.get(token) {
            return *found;
        }
        let found = token.well_known_method();
        self.well_known.insert(token.clone(), found);
        found
    }

    /// The field definition `insn`'s token names, directly or through a
    /// member reference.
    pub(crate) fn field_operand(
        &mut self,
        insn: &Instruction,
        external: Option<&dyn ExternalModules>,
    ) -> Option<Entry<Field>> {
        let Operand::Token(token) = &insn.operand else {
            return None;
        };
        if let MemberToken::Field(field) = token {
            return Some(field.clone());
        }
        if let Some(found) = self.fields.get(token) {
            return found.clone();
        }
        let found = field_of(token).or_else(|| external?.field(token));
        self.fields.insert(token.clone(), found.clone());
        found
    }

    /// The method definition `token` calls: one of the module (see
    /// [`callee_method`]), or one `external` finds in another assembly that
    /// the interpreter can run.
    pub(crate) fn callee(
        &mut self,
        token: &MemberToken,
        external: Option<&dyn ExternalModules>,
    ) -> Option<Entry<Method>> {
        if let MemberToken::Method(method) = token {
            return Some(method.clone());
        }
        if let Some(found) = self.methods.get(token) {
            return found.clone();
        }
        let found = callee_method(token).or_else(|| external_callee(token, external?));
        self.methods.insert(token.clone(), found.clone());
        found
    }

    /// The override a `callvirt` of `token` reaches on an object of type
    /// `receiver_type` instantiated with `type_args`, computed by `resolve`
    /// the first time.
    pub(crate) fn override_of(
        &mut self,
        receiver_type: &Entry<TypeDef>,
        type_args: &[TypeSig],
        token: &MemberToken,
        resolve: impl FnOnce(&Entry<TypeDef>, &[TypeSig]) -> Option<Entry<Method>>,
    ) -> Option<Entry<Method>> {
        let known = self
            .overrides
            .get(receiver_type)
            .and_then(|of_type| of_type.get(token))
            .and_then(|under| under.iter().find(|(args, _)| args == type_args));
        if let Some((_, found)) = known {
            return found.clone();
        }
        let found = resolve(receiver_type, type_args);
        self.overrides
            .entry(receiver_type.clone())
            .or_default()
            .entry(token.clone())
            .or_default()
            .push((type_args.to_vec(), found.clone()));
        found
    }

    /// Whether an object of type `ty` is an instance of `target`, computed
    /// by `decide` the first time.
    pub(crate) fn derives_from(
        &mut self,
        ty: Entry<TypeDef>,
        target: &TypeDefOrRef,
        decide: impl FnOnce(&Entry<TypeDef>) -> Option<bool>,
    ) -> Option<bool> {
        if let Some(known) = self.derived.get(&ty).and_then(|of| of.get(target)) {
            return *known;
        }
        let decided = decide(&ty);
        self.derived
            .entry(ty)
            .or_default()
            .insert(target.clone(), decided);
        decided
    }

    /// `insn` with its token resolved under `generics`
    /// (see [`Instantiation::resolve_instruction`]).
    pub(crate) fn resolve_instruction(
        &mut self,
        generics: &Instantiation,
        insn: &Instruction,
    ) -> Option<Instruction> {
        if generics.is_empty() {
            return None;
        }
        let Operand::Token(token) = &insn.operand else {
            return None;
        };
        let known = self
            .resolved
            .get(token)
            .and_then(|known| known.iter().find(|(under, _)| under == generics));
        let resolved = match known {
            // Most tokens name nothing of the frame's parameters and stay
            // as they are.
            Some((_, resolved)) => resolved.as_ref()?.clone(),
            None => {
                let resolved = generics.resolve_token(token);
                self.resolved
                    .entry(token.clone())
                    .or_default()
                    .push((generics.clone(), resolved.clone()));
                resolved?
            }
        };
        Some(Instruction::new(insn.opcode, Operand::Token(resolved)))
    }

    /// Records the call `token` names in `report` as unmodeled, the first
    /// time this run makes it.
    pub(crate) fn record_unmodeled(&mut self, token: &MemberToken, report: &mut VmReport) {
        if self.unmodeled.insert(token.clone()) {
            let callee = unmodeled_callee_of(token, self.well_known_method(token));
            report.record_unmodeled(callee);
        }
    }
}
