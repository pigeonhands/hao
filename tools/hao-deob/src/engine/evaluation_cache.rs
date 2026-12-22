//! Results of evaluating in-module methods with constant arguments, kept while
//! they can't have changed.

use std::collections::HashMap;

use hao::dotnet::entries::{Entry, Method};
use hao::dotnet::il::MethodBody;
use hao_vm::VmString;

use crate::engine::body_versions::{BodyVersions, Stamp};
use crate::engine::callees::Reachable;
use crate::engine::value::Value;

/// A constant argument an evaluation is keyed by.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum ArgumentKey {
    Null,
    I32(i32),
    I64(i64),
    Str(VmString),
}

impl ArgumentKey {
    /// The key for `value`, or `None` for a value that isn't a plain constant.
    fn of(value: &Value) -> Option<Self> {
        match value {
            Value::Null => Some(ArgumentKey::Null),
            Value::I32(n) => Some(ArgumentKey::I32(*n)),
            Value::I64(n) => Some(ArgumentKey::I64(*n)),
            Value::Str(text) => Some(ArgumentKey::Str(text.clone())),
            Value::Unknown
            | Value::F64(..)
            | Value::Array(_)
            | Value::Encoding(_)
            | Value::ElemRef(..)
            | Value::Native(_)
            | Value::Object(_)
            | Value::FieldRef(..)
            | Value::LocalRef(_)
            | Value::ArgRef(_)
            | Value::BoxRef(_)
            | Value::BytePtr(..)
            | Value::TypedRef(_)
            | Value::StaticRef(_)
            | Value::Boxed(_)
            | Value::Bcl(_)
            | Value::Type(_) => None,
        }
    }
}

/// One evaluation's result, with what it takes to tell it is still good.
struct Evaluation {
    computed_from: ComputedFrom,
    result: Option<Value>,
}

/// The bodies an evaluation could enter, as they were when it ran.
enum ComputedFrom {
    /// Copies of the bodies, compared against the methods' bodies as they are.
    Bodies(Vec<(Entry<Method>, Option<MethodBody>)>),
    /// The methods, and when the evaluation ran by a count of body rewrites.
    Versions(Vec<Entry<Method>>, Stamp),
}

impl Evaluation {
    /// Whether every body the evaluation could enter is still what it was.
    /// An evaluation stamped by a count of rewrites is checked against
    /// `versions`, which must be that count.
    fn is_current(&self, versions: Option<&BodyVersions>) -> bool {
        match (&self.computed_from, versions) {
            (ComputedFrom::Bodies(bodies), _) => bodies
                .iter()
                .all(|(method, body)| method.get().body == *body),
            (ComputedFrom::Versions(methods, stamp), Some(versions)) => {
                versions.unchanged_since(*stamp, methods)
            }
            (ComputedFrom::Versions(..), None) => false,
        }
    }
}

/// Results of strictly pure evaluations against fresh statics, by method and
/// constant arguments.
///
/// Such a result depends on the arguments and on the bodies the run may enter
/// ([`Reachable`]), so each is stored with those methods and used only while
/// their bodies are unchanged: by a count of body rewrites ([`BodyVersions`])
/// when the caller keeps one, else by comparing against a copy of the bodies.
/// A run that could enter a body not known up front (a virtual call on an
/// in-module object) is never stored.
#[derive(Default)]
pub(crate) struct EvaluationCache {
    #[allow(clippy::mutable_key_type)] // Entry hashes by pointer identity.
    evaluations: HashMap<(Entry<Method>, Vec<ArgumentKey>), Evaluation>,
    /// The [stretch](BodyVersions::stretch) the stored evaluations are from.
    stretch: Option<(u64, u64)>,
}

impl EvaluationCache {
    /// The result of `evaluate`, which evaluates `method` with `args`: the stored
    /// one if it is still current. `versions` is the count of body rewrites
    /// kept by whoever is rewriting the module, if someone is.
    pub(crate) fn get_or_evaluate(
        &mut self,
        method: &Entry<Method>,
        args: &[Value],
        versions: Option<&BodyVersions>,
        evaluate: impl FnOnce() -> Option<Value>,
    ) -> Option<Value> {
        let Some(arguments) = args.iter().map(ArgumentKey::of).collect::<Option<Vec<_>>>() else {
            return evaluate();
        };
        // After a module-wide change nothing stored is current, and the
        // methods it is stored under may not be in the module any more.
        let stretch = versions.map(BodyVersions::stretch);
        if stretch.is_some() && stretch != self.stretch {
            self.evaluations.clear();
            self.stretch = stretch;
        }
        let key = (method.clone(), arguments);
        if let Some(evaluation) = self.evaluations.get(&key) {
            if evaluation.is_current(versions) {
                return evaluation.result.clone();
            }
        }
        let result = evaluate();
        match Reachable::from(method) {
            Some(reachable) if !reachable.may_enter_unnamed_methods() => {
                let computed_from = match versions {
                    Some(versions) => ComputedFrom::Versions(
                        reachable.methods.into_iter().collect(),
                        versions.stamp(),
                    ),
                    None => ComputedFrom::Bodies(
                        reachable
                            .methods
                            .into_iter()
                            .map(|method| {
                                let body = method.get().body.clone();
                                (method, body)
                            })
                            .collect(),
                    ),
                };
                self.evaluations.insert(
                    key,
                    Evaluation {
                        computed_from,
                        result: result.clone(),
                    },
                );
            }
            _ => {
                self.evaluations.remove(&key);
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;
    use hao::dotnet::il::{Emitter, OpCode};
    use hao::prelude::*;

    fn returning(value: i32) -> MethodBody {
        Emitter::build(|e| {
            e.ldc_i4(value).ret();
        })
    }

    /// Two static methods, the first of which calls the second.
    fn caller_and_callee() -> (Module, Entry<Method>, Entry<Method>) {
        let mut module = Module::new("T", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let holder = module.add_static_class("T", "H").unwrap();
        let signature = || MethodSig::new_static(TypeSig::INT32, vec![]);
        let callee =
            holder.add_method(Method::public_static("Callee", signature()).with_body(returning(1)));
        let caller = holder.add_method(Method::public_static("Caller", signature()).with_body(
            Emitter::build(|e| {
                e.call(callee.clone()).ldc_i4(1).op(OpCode::Add).ret();
            }),
        ));
        (module, caller, callee)
    }

    #[test]
    fn repeats_are_served_until_a_reachable_body_changes() {
        let (_module, caller, callee) = caller_and_callee();
        let runs = Cell::new(0);
        let mut cache = EvaluationCache::default();
        let mut evaluate = |args: &[Value]| {
            cache.get_or_evaluate(&caller, args, None, || {
                runs.set(runs.get() + 1);
                Some(Value::I32(runs.get()))
            })
        };
        assert_eq!(evaluate(&[Value::I32(5)]), Some(Value::I32(1)));
        assert_eq!(evaluate(&[Value::I32(5)]), Some(Value::I32(1)), "repeated");
        assert_eq!(
            evaluate(&[Value::I32(6)]),
            Some(Value::I32(2)),
            "other argument"
        );
        // Not the caller's own body, but one its evaluation enters.
        callee.edit_body(|body| *body = returning(2));
        assert_eq!(
            evaluate(&[Value::I32(5)]),
            Some(Value::I32(3)),
            "callee changed"
        );
    }

    #[test]
    fn a_reference_argument_is_never_served_from_the_cache() {
        let (_module, caller, _) = caller_and_callee();
        let runs = Cell::new(0);
        let mut cache = EvaluationCache::default();
        for _ in 0..2 {
            cache.get_or_evaluate(&caller, &[Value::Unknown], None, || {
                runs.set(runs.get() + 1);
                None
            });
        }
        assert_eq!(runs.get(), 2);
    }

    #[test]
    fn a_count_of_rewrites_stands_in_for_comparing_bodies() {
        let (_module, caller, callee) = caller_and_callee();
        let versions = BodyVersions::new();
        let runs = Cell::new(0);
        let mut cache = EvaluationCache::default();
        let mut evaluate = |versions: &BodyVersions| {
            cache.get_or_evaluate(&caller, &[], Some(versions), || {
                runs.set(runs.get() + 1);
                Some(Value::I32(runs.get()))
            })
        };
        assert_eq!(evaluate(&versions), Some(Value::I32(1)));
        assert_eq!(evaluate(&versions), Some(Value::I32(1)), "repeated");
        versions.note_changed(&callee);
        assert_eq!(evaluate(&versions), Some(Value::I32(2)), "callee rewritten");
        assert_eq!(
            evaluate(&BodyVersions::new()),
            Some(Value::I32(3)),
            "another count knows nothing of this result"
        );
    }

    #[test]
    fn a_module_wide_change_empties_the_cache() {
        let (_module, caller, _) = caller_and_callee();
        let versions = BodyVersions::new();
        let mut cache = EvaluationCache::default();
        cache.get_or_evaluate(&caller, &[], Some(&versions), || Some(Value::I32(1)));
        cache.get_or_evaluate(&caller, &[Value::I32(1)], Some(&versions), || None);
        assert_eq!(cache.evaluations.len(), 2);
        versions.note_all_changed();
        cache.get_or_evaluate(&caller, &[], Some(&versions), || Some(Value::I32(2)));
        assert_eq!(cache.evaluations.len(), 1, "the stale results are gone");
    }
}
