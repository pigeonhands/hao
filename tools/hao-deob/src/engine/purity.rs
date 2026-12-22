//! When a call may be replaced by the value one evaluation of it returned:
//! when it is a function of its arguments alone.
//!
//! Replacing a call drops everything else the call does and freezes whatever it
//! read, so three things have to hold, and this module is the one place that
//! decides them:
//!
//! - the arguments are scalars ([`are_scalar_arguments`]): a reference argument
//!   names storage the callee may write, and the caller reads afterwards;
//! - no body the call may enter writes a static or reads one whose value
//!   changes between calls ([`is_function_of_arguments`]);
//! - the evaluation left the static store as it found it
//!   ([`evaluate_leaving_statics`]), which catches a write through a reference
//!   the store holds (an element of a static array, a field of a static
//!   object) whatever path the reference took.

use std::collections::HashSet;
use std::hash::{DefaultHasher, Hash, Hasher};

use hao::dotnet::entries::{Entry, Field, Method, TypeDef};
use hao::dotnet::il::{MemberToken, OpCode, Operand};
use hao::dotnet::md::streams::tables_stream::TypeAttributes;

use crate::engine::callees::Reachable;
use crate::engine::interp::{self, StaticStore};
use crate::engine::value::Value;

/// Whether every argument is a scalar: `null`, a 32- or 64-bit integer, a
/// float or a string. Only such a call can be a function of its arguments;
/// an array or object argument may be written by the callee.
pub(crate) fn are_scalar_arguments(arguments: &[Value]) -> bool {
    arguments.iter().all(|argument| match argument {
        Value::Null | Value::I32(_) | Value::I64(_) | Value::F64(..) | Value::Str(_) => true,
        Value::Unknown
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
        | Value::Type(_) => false,
    })
}

/// The statics an evaluation may read.
pub(crate) enum StaticReads<'a> {
    /// None: the evaluation runs against a store of its own.
    None,
    /// Those of the module's initialized store that `is_stable` accepts: the
    /// ones holding the same value, and the same contents, at every call.
    Initialized {
        /// Whether a static is the same at every call.
        is_stable: &'a dyn Fn(&Entry<Field>) -> bool,
        /// Whether running a type's `.cctor` does nothing but assign the
        /// type's own statics, so that when it first runs can't be told.
        initializes_silently: &'a dyn Fn(&Entry<TypeDef>) -> bool,
        /// The methods a delegate held by a static may enter.
        delegate_targets: &'a DelegateTargets,
    },
}

/// The in-module methods whose address is taken somewhere in the module: what
/// invoking a delegate of unknown origin may enter.
#[derive(Default)]
pub(crate) struct DelegateTargets {
    methods: Vec<Entry<Method>>,
}

impl DelegateTargets {
    /// Collects the methods `ldftn`/`ldvirtftn` name in `methods`' bodies.
    #[allow(clippy::mutable_key_type)] // Entry hashes by pointer identity.
    pub(crate) fn of(methods: &[Entry<Method>]) -> Self {
        let mut targets = HashSet::new();
        for method in methods {
            let method = method.get();
            let Some(body) = method.body.as_ref() else {
                continue;
            };
            for instruction in &body.instructions {
                if !matches!(instruction.opcode, OpCode::Ldftn | OpCode::Ldvirtftn) {
                    continue;
                }
                if let Operand::Token(token) = &instruction.operand {
                    targets.extend(interp::callee_method(token));
                }
            }
        }
        Self {
            methods: targets.into_iter().collect(),
        }
    }
}

/// How many methods [`is_function_of_arguments`] looks at before giving up.
const VISITED_LIMIT: usize = 256;

/// Whether every body a call of `method` may enter leaves the statics alone
/// and reads only those `static_reads` allows, so that the call's result
/// depends on nothing but its arguments.
///
/// `false` when the bodies can't all be named: past the reachability limit,
/// or when one may dispatch to an in-module method chosen at run time.
#[allow(clippy::mutable_key_type)] // Entry hashes by pointer identity.
pub(crate) fn is_function_of_arguments(
    method: &Entry<Method>,
    static_reads: &StaticReads<'_>,
) -> bool {
    let mut visited: HashSet<Entry<Method>> = HashSet::new();
    let mut roots = vec![method.clone()];
    let mut delegates_followed = false;
    while let Some(root) = roots.pop() {
        if visited.contains(&root) {
            continue;
        }
        let Some(reachable) = Reachable::from(&root) else {
            return false;
        };
        if reachable.may_enter_unnamed_methods() {
            return false;
        }
        if reachable.invokes_delegate && !delegates_followed {
            delegates_followed = true;
            if let StaticReads::Initialized {
                delegate_targets, ..
            } = static_reads
            {
                roots.extend(delegate_targets.methods.iter().cloned());
            }
        }
        if !reachable
            .methods
            .iter()
            .all(|reached| leaves_statics_alone(reached, static_reads))
        {
            return false;
        }
        visited.extend(reachable.methods);
        if visited.len() > VISITED_LIMIT {
            return false;
        }
    }
    true
}

/// Whether `method`'s own body writes no static and reads only those
/// `static_reads` allows, and entering it runs no type initializer that
/// could be observed.
fn leaves_statics_alone(method: &Entry<Method>, static_reads: &StaticReads<'_>) -> bool {
    let method = method.get();
    let Some(body) = method.body.as_ref() else {
        return true;
    };
    // The call may be the first use of the method's type, which runs its
    // `.cctor`; the replacement would not.
    if let Some(owner) = method.declaring_type.upgrade() {
        let silent = match static_reads {
            StaticReads::None => false,
            StaticReads::Initialized {
                initializes_silently,
                ..
            } => initializes_silently(&owner),
        };
        if !silent && runs_initializer_when_called(&owner.get()) {
            return false;
        }
    }
    body.instructions
        .iter()
        .all(|instruction| match instruction.opcode {
            OpCode::Stsfld | OpCode::Ldsflda => false,
            OpCode::Ldsfld => match (&instruction.operand, static_reads) {
                (
                    Operand::Token(MemberToken::Field(field)),
                    StaticReads::Initialized { is_stable, .. },
                ) => is_stable(field),
                // A static of another assembly or of a generic instantiation:
                // nothing is known about who writes it.
                _ => false,
            },
            _ => true,
        })
}

/// Whether calling a method of `owner` may run a type initializer: the type
/// has a `.cctor`, and isn't marked to run it only on its first static field
/// access.
fn runs_initializer_when_called(owner: &TypeDef) -> bool {
    !owner.flags.contains(TypeAttributes::BeforeFieldInit)
        && owner.methods.iter().any(|method| method.get().is_cctor())
}

/// The static store changed during an evaluation that had to leave it alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct StaticsChanged;

/// Runs `evaluate` against `statics` and returns its result, or
/// [`StaticsChanged`] when the store, or anything reachable from it, isn't
/// what it was before.
pub(crate) fn evaluate_leaving_statics(
    statics: &mut StaticStore,
    evaluate: impl FnOnce(&mut StaticStore) -> Option<Value>,
) -> Result<Option<Value>, StaticsChanged> {
    let before = fingerprint(statics);
    let result = evaluate(statics);
    if fingerprint(statics) == before {
        Ok(result)
    } else {
        Err(StaticsChanged)
    }
}

/// A hash of every static and of everything reachable from one.
fn fingerprint(statics: &StaticStore) -> u64 {
    // The store iterates in no fixed order, so the per-field hashes are summed.
    statics
        .iter()
        .map(|(field, type_arguments, value)| {
            let mut hasher = DefaultHasher::new();
            field.hash(&mut hasher);
            type_arguments.hash(&mut hasher);
            hash_value(value, &mut hasher, &mut HashSet::new());
            hasher.finish()
        })
        .fold(0u64, u64::wrapping_add)
}

/// Hashes `value` with what it refers to; `visiting` holds the references
/// already entered, so a cyclic graph terminates.
fn hash_value(value: &Value, hasher: &mut DefaultHasher, visiting: &mut HashSet<usize>) {
    std::mem::discriminant(value).hash(hasher);
    match value {
        Value::Unknown | Value::Null => {}
        Value::I32(number) => number.hash(hasher),
        Value::I64(number) => number.hash(hasher),
        Value::F64(number, _) => number.to_bits().hash(hasher),
        Value::Str(text) => text.hash(hasher),
        Value::Array(array) => hash_array(array, hasher, visiting),
        Value::ElemRef(array, index) | Value::BytePtr(array, index) => {
            index.hash(hasher);
            hash_array(array, hasher, visiting);
        }
        Value::Object(object) => hash_object(object, hasher, visiting),
        Value::FieldRef(object, field) => {
            field.hash(hasher);
            hash_object(object, hasher, visiting);
        }
        Value::LocalRef(index) | Value::ArgRef(index) => index.hash(hasher),
        // The remaining values print their state, one level deep.
        Value::Encoding(_)
        | Value::Native(_)
        | Value::BoxRef(_)
        | Value::TypedRef(_)
        | Value::StaticRef(_)
        | Value::Boxed(_)
        | Value::Bcl(_)
        | Value::Type(_) => format!("{value:?}").hash(hasher),
    }
}

fn hash_array(
    array: &crate::engine::value::Array,
    hasher: &mut DefaultHasher,
    visiting: &mut HashSet<usize>,
) {
    if !visiting.insert(std::rc::Rc::as_ptr(array) as usize) {
        return;
    }
    let array = array.borrow();
    array.items.len().hash(hasher);
    for item in &array.items {
        hash_value(item, hasher, visiting);
    }
}

fn hash_object(
    object: &crate::engine::value::Object,
    hasher: &mut DefaultHasher,
    visiting: &mut HashSet<usize>,
) {
    if !visiting.insert(std::rc::Rc::as_ptr(object) as usize) {
        return;
    }
    let object = object.borrow();
    for (field, value) in object.fields() {
        field.hash(hasher);
        hash_value(value, hasher, visiting);
    }
    if let Some(native) = &object.native_base {
        format!("{native:?}").hash(hasher);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hao::dotnet::il::Emitter;
    use hao::prelude::*;

    fn static_field(holder: &Entry<TypeDef>, name: &str, ty: TypeSig) -> Entry<Field> {
        holder.add_field(Field::new(
            FieldFlags::Private | FieldFlags::Static,
            name,
            FieldSig { ty },
        ))
    }

    #[test]
    fn only_scalars_are_scalar_arguments() {
        assert!(are_scalar_arguments(&[
            Value::Null,
            Value::I32(1),
            Value::I64(2),
            Value::Str("text".into()),
        ]));
        assert!(!are_scalar_arguments(&[Value::array(None, vec![])]));
        assert!(!are_scalar_arguments(&[Value::Unknown]));
    }

    #[test]
    fn a_static_write_in_a_callee_is_found() {
        let mut module = Module::new("T", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let holder = module.add_static_class("T", "H").unwrap();
        let counter = static_field(&holder, "counter", TypeSig::INT32);
        let signature = || MethodSig::new_static(TypeSig::INT32, vec![]);
        let writer = holder.add_method(Method::public_static("Writer", signature()).with_body(
            Emitter::build(|e| {
                e.ldc_i4(1).stsfld(counter.clone()).ldc_i4(1).ret();
            }),
        ));
        let reader = holder.add_method(Method::public_static("Reader", signature()).with_body(
            Emitter::build(|e| {
                e.ldsfld(counter.clone()).ret();
            }),
        ));
        let calls = |callee: &Entry<Method>| {
            let callee = callee.clone();
            holder.add_method(Method::public_static("Calls", signature()).with_body(
                Emitter::build(|e| {
                    e.call(callee).ret();
                }),
            ))
        };
        let (calls_writer, calls_reader) = (calls(&writer), calls(&reader));
        let targets = DelegateTargets::default();
        let reading = |is_stable: &dyn Fn(&Entry<Field>) -> bool, method: &Entry<Method>| {
            is_function_of_arguments(
                method,
                &StaticReads::Initialized {
                    is_stable,
                    initializes_silently: &|_| true,
                    delegate_targets: &targets,
                },
            )
        };
        assert!(!reading(&|_| true, &calls_writer));
        assert!(reading(&|_| true, &calls_reader));
        assert!(!reading(&|_| false, &calls_reader));
        assert!(!is_function_of_arguments(&calls_reader, &StaticReads::None));
    }

    #[test]
    fn a_write_through_a_static_array_changes_the_fingerprint() {
        let mut module = Module::new("T", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let holder = module.add_static_class("T", "H").unwrap();
        let table = static_field(&holder, "table", TypeSig::sz_array(TypeSig::INT32));
        let mut statics = StaticStore::new();
        statics.set(&table, Value::array(None, vec![Value::I32(1)]));

        let read = evaluate_leaving_statics(&mut statics, |statics| Some(statics.get(&table)));
        assert!(read.is_ok());

        let written = evaluate_leaving_statics(&mut statics, |statics| {
            if let Value::Array(array) = statics.get(&table) {
                array.borrow_mut().items[0] = Value::I32(2);
            }
            None
        });
        assert_eq!(written, Err(StaticsChanged));
    }
}
