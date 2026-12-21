//! Results of evaluating in-module methods with constant arguments, kept while
//! they can't have changed.

use std::collections::HashMap;

use hao::dotnet::entries::{Entry, Method};
use hao::dotnet::il::MethodBody;
use hao_vm::VmString;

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

/// One evaluation's result, with the bodies it was computed from.
struct Evaluation {
    bodies: Vec<(Entry<Method>, Option<MethodBody>)>,
    result: Option<Value>,
}

impl Evaluation {
    /// Whether every body the evaluation could enter is still what it was.
    fn is_current(&self) -> bool {
        self.bodies
            .iter()
            .all(|(method, body)| method.get().body == *body)
    }
}

/// Results of strictly pure evaluations against fresh statics, by method and
/// constant arguments.
///
/// Such a result depends on the arguments and on the bodies the run may enter
/// ([`Reachable`]), so each is stored with a copy of those bodies and used only
/// while they compare equal. A run that could enter a body not known up front (a
/// virtual call on an in-module object) is never stored.
#[derive(Default)]
pub(crate) struct EvaluationCache {
    #[allow(clippy::mutable_key_type)] // Entry hashes by pointer identity.
    evaluations: HashMap<(Entry<Method>, Vec<ArgumentKey>), Evaluation>,
}

impl EvaluationCache {
    /// The result of `evaluate`, which evaluates `method` with `args`: the stored
    /// one if it is still current.
    pub(crate) fn get_or_evaluate(
        &mut self,
        method: &Entry<Method>,
        args: &[Value],
        evaluate: impl FnOnce() -> Option<Value>,
    ) -> Option<Value> {
        let Some(arguments) = args.iter().map(ArgumentKey::of).collect::<Option<Vec<_>>>() else {
            return evaluate();
        };
        let key = (method.clone(), arguments);
        if let Some(evaluation) = self.evaluations.get(&key) {
            if evaluation.is_current() {
                return evaluation.result.clone();
            }
        }
        let result = evaluate();
        match Reachable::from(method) {
            Some(reachable) if !(reachable.may_dispatch && reachable.names_module_types) => {
                let bodies = reachable
                    .methods
                    .into_iter()
                    .map(|method| {
                        let body = method.get().body.clone();
                        (method, body)
                    })
                    .collect();
                self.evaluations.insert(
                    key,
                    Evaluation {
                        bodies,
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
            cache.get_or_evaluate(&caller, args, || {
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
            cache.get_or_evaluate(&caller, &[Value::Unknown], || {
                runs.set(runs.get() + 1);
                None
            });
        }
        assert_eq!(runs.get(), 2);
    }
}
