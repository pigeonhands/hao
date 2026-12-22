//! Replacing a call by the value one evaluation of it returned.
//!
//! Whether a call is a function of its arguments alone is the interpreter's
//! to say: [`evaluate_call`] runs it under [`Purity::ArgumentsOnly`], which gives
//! no value once the run writes a static, writes storage it was handed,
//! reads a static that can change, or does anything a strict run refuses.
//! The run also says which statics it read, which types it used and which of
//! those it accessed a static of ([`Evaluated::statics_read`],
//! [`Evaluated::types_used`], [`Evaluated::types_with_a_static_accessed`]).
//!
//! A run can't see what lies outside it, and that is decided here and by the
//! callers:
//!
//! - which arguments a run may be handed ([`are_plain_data`]);
//! - which statics hold the same value at every call
//!   ([`Initialized::is_invariant`]): that depends on every other body of the
//!   module, and on other assemblies;
//! - what the type initializers of the types the run used do, and whether
//!   they have finished where the call stands: they ran, or didn't, before
//!   the evaluation started, and the replacement no longer causes them.

use hao::dotnet::entries::{Entry, Method, TypeDef};
#[cfg(test)]
use hao::dotnet::il::MethodBody;
use hao_vm::Purity;

use crate::engine::interp::{self, Host, RunCache, StaticField, StaticStore, VmError, VmOptions};
use crate::engine::value::Value;

/// Whether every argument is plain data: `null`, a number, a string, or an
/// array of plain data.
///
/// A run may be handed an array: it gives no value when it writes one. A
/// pointer to a local or argument of the caller means nothing inside the
/// run. An object is left out because the value tracking that supplies the
/// arguments follows what an array holds through the calls and stores it
/// escapes to, and does not do so for an object's fields.
pub(crate) fn are_plain_data(arguments: &[Value]) -> bool {
    arguments.iter().all(is_plain_data)
}

fn is_plain_data(value: &Value) -> bool {
    match value {
        Value::Null | Value::I32(_) | Value::I64(_) | Value::F64(..) | Value::Str(_) => true,
        Value::Array(array) => array.borrow().items.iter().all(is_plain_data),
        Value::Unknown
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
    }
}

/// The module's statics as its type initializers left them, for a run that
/// may read them.
pub(crate) struct Initialized<'a> {
    /// The store the initializers filled.
    pub(crate) statics: &'a mut StaticStore,
    /// Whether a static holds its initialized value, and an array or object
    /// in it its initialized contents, at every call.
    pub(crate) is_invariant: &'a dyn Fn(&StaticField) -> bool,
    /// What the run reaches the module's resources through.
    pub(crate) host: Host<'a>,
}

/// What a run that was a function of its arguments returned and used.
#[derive(Debug)]
pub(crate) struct Evaluated {
    /// The value the run returned.
    pub(crate) value: Value,
    /// Every static the run read.
    pub(crate) statics_read: Vec<StaticField>,
    /// Every type a method of which the run entered, or a static of which it
    /// accessed: the types whose initialization the call may be the first to
    /// cause. The evaluated method's own type is the first of them.
    pub(crate) types_used: Vec<Entry<TypeDef>>,
    /// Those of [`types_used`](Self::types_used) a static field of which the
    /// run accessed: the use that initializes even a type marked to wait for
    /// one.
    pub(crate) types_with_a_static_accessed: Vec<Entry<TypeDef>>,
}

impl Evaluated {
    /// The types declaring the statics the run read.
    pub(crate) fn owners_of_statics_read(&self) -> impl Iterator<Item = Entry<TypeDef>> + '_ {
        self.statics_read
            .iter()
            .filter_map(|read| read.field.get().declaring_type.upgrade())
    }
}

/// Runs a call of `method` with `arguments` as a function of them alone:
/// what it returned and used, or why the call can't be replaced by a value.
///
/// Without `initialized` the run has no statics: one it reads is unknown.
/// `run_cache` keeps metadata lookups between runs of one module.
pub(crate) fn evaluate_call(
    method: &Entry<Method>,
    arguments: &[Value],
    initialized: Option<Initialized<'_>>,
    run_cache: Option<&mut RunCache>,
) -> Result<Evaluated, VmError> {
    let declared = method.get();
    let body = declared.body.as_ref().ok_or(VmError::NotInterpretable)?;
    let run = interp::Run::body_of(method, body);
    evaluate_run(run, arguments, initialized, run_cache)
}

/// [`evaluate_call`] for a body that belongs to no method: the run uses no
/// type on the body's own account.
#[cfg(test)]
pub(crate) fn evaluate(
    body: &MethodBody,
    arguments: &[Value],
    initialized: Option<Initialized<'_>>,
    run_cache: Option<&mut RunCache>,
) -> Result<Evaluated, VmError> {
    evaluate_run(interp::Run::body(body), arguments, initialized, run_cache)
}

fn evaluate_run<'a>(
    mut run: interp::Run<'a>,
    arguments: &'a [Value],
    initialized: Option<Initialized<'a>>,
    run_cache: Option<&'a mut RunCache>,
) -> Result<Evaluated, VmError> {
    run = run.args(arguments);
    let mut options = VmOptions {
        purity: Purity::ArgumentsOnly,
        record_statics: true,
        ..VmOptions::default()
    };
    if let Some(initialized) = initialized {
        options.host = initialized.host;
        options.init_types = true;
        options.invariant_statics = Some(initialized.is_invariant);
        run = run.statics(initialized.statics);
    }
    if let Some(run_cache) = run_cache {
        run = run.caches(run_cache);
    }
    let (outcome, mut report) = run.options(options).explained_with_report();
    let value = outcome?;
    let used = report.statics.take().map(|used| *used).unwrap_or_default();
    let types_with_a_static_accessed = used
        .types
        .iter()
        .filter(|used| used.uses.static_accessed)
        .map(|used| used.ty.clone())
        .collect();
    Ok(Evaluated {
        value,
        statics_read: used.read,
        types_used: used.types.into_iter().map(|used| used.ty).collect(),
        types_with_a_static_accessed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use hao::dotnet::entries::{Field, Method};
    use hao::dotnet::il::{Emitter, OpCode};
    use hao::prelude::*;
    use hao_vm::Impurity;

    struct Holder {
        _module: Module,
        class: Entry<TypeDef>,
    }

    impl Holder {
        fn new() -> Self {
            let mut module = Module::new("T", ModuleKind::Dll, TargetRuntime::NetCore(9));
            let class = module.add_static_class("T", "H").unwrap();
            Self {
                _module: module,
                class,
            }
        }

        fn static_field(&self, name: &str, ty: TypeSig) -> Entry<Field> {
            self.class.add_field(Field::new(
                FieldFlags::Private | FieldFlags::Static,
                name,
                FieldSig { ty },
            ))
        }

        fn method(
            &self,
            name: &str,
            parameters: Vec<TypeSig>,
            build: impl FnOnce(&mut Emitter),
        ) -> Entry<Method> {
            let signature = MethodSig::new_static(TypeSig::INT32, parameters);
            self.class
                .add_method(Method::public_static(name, signature).with_body(Emitter::build(build)))
        }
    }

    fn evaluate_method(
        method: &Entry<Method>,
        arguments: &[Value],
        initialized: Option<Initialized<'_>>,
    ) -> Result<Value, VmError> {
        let evaluated = evaluate(
            method.get().body.as_ref().unwrap(),
            arguments,
            initialized,
            None,
        )?;
        Ok(evaluated.value)
    }

    #[test]
    fn numbers_strings_and_arrays_of_them_are_plain_data() {
        assert!(are_plain_data(&[
            Value::Null,
            Value::I32(1),
            Value::I64(2),
            Value::Str("text".into()),
            Value::array(None, vec![Value::I32(3)]),
        ]));
        assert!(!are_plain_data(&[Value::LocalRef(0)]));
        assert!(!are_plain_data(&[Value::array(None, vec![Value::Unknown])]));
    }

    #[test]
    fn a_callee_writing_the_callers_array_is_refused() {
        let holder = Holder::new();
        let int_array = || vec![TypeSig::sz_array(TypeSig::INT32)];
        // static int Fill(int[] a) { a[0] = 9; return 1; }
        let fill = holder.method("Fill", int_array(), |e| {
            e.ldarg(0).ldc_i4(0).ldc_i4(9).op(OpCode::Stelem_I4);
            e.ldc_i4(1).ret();
        });
        // static int First(int[] a) => a[0];
        let first = holder.method("First", int_array(), |e| {
            e.ldarg(0).ldc_i4(0).op(OpCode::Ldelem_I4).ret();
        });
        let through = |callee: &Entry<Method>| {
            let callee = callee.clone();
            holder.method("Through", int_array(), |e| {
                e.ldarg(0).call(callee).ret();
            })
        };
        let arguments = [Value::array(None, vec![Value::I32(4)])];
        assert!(matches!(
            evaluate_method(&through(&fill), &arguments, None),
            Err(VmError::Impure(Impurity::HeapWrite))
        ));
        assert_eq!(
            evaluate_method(&through(&first), &arguments, None).ok(),
            Some(Value::I32(4))
        );
    }

    #[test]
    fn a_static_write_two_calls_down_is_refused() {
        let holder = Holder::new();
        let counter = holder.static_field("counter", TypeSig::INT32);
        // static int Bump() { counter = 1; return 1; }
        let bump = holder.method("Bump", vec![], |e| {
            e.ldc_i4(1).stsfld(counter.clone()).ldc_i4(1).ret();
        });
        let middle = holder.method("Middle", vec![], |e| {
            e.call(bump.clone()).ret();
        });
        let outer = holder.method("Outer", vec![], |e| {
            e.call(middle.clone()).ret();
        });
        let mut statics = StaticStore::new();
        let initialized = Initialized {
            statics: &mut statics,
            is_invariant: &|_| true,
            host: Host::default(),
        };
        assert!(matches!(
            evaluate_method(&outer, &[], Some(initialized)),
            Err(VmError::Impure(Impurity::StaticWrite(_)))
        ));
        assert!(matches!(
            evaluate_method(&outer, &[], None),
            Err(VmError::Impure(Impurity::StaticWrite(_)))
        ));
        assert_eq!(statics.iter().count(), 0);
    }

    #[test]
    fn a_read_of_a_static_written_at_run_time_is_refused() {
        let holder = Holder::new();
        let key = holder.static_field("key", TypeSig::INT32);
        // static int Decode(int x) => x ^ key;
        let decode = holder.method("Decode", vec![TypeSig::INT32], |e| {
            e.ldarg(0).ldsfld(key.clone()).op(OpCode::Xor).ret();
        });
        let mut statics = StaticStore::new();
        statics.mark_initialized(&holder.class);
        statics.set(&key, Value::I32(5));
        let mut evaluate_with = |written_at_run_time: bool| {
            let initialized = Initialized {
                statics: &mut statics,
                is_invariant: &|_| !written_at_run_time,
                host: Host::default(),
            };
            evaluate_method(&decode, &[Value::I32(3)], Some(initialized))
        };
        assert!(matches!(
            evaluate_with(true),
            Err(VmError::Impure(Impurity::StaticRead(_)))
        ));
        assert_eq!(evaluate_with(false).ok(), Some(Value::I32(6)));
    }

    #[test]
    fn a_run_says_which_types_it_used_and_which_statics_it_read() {
        let mut module = Module::new("T", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let keys = module.add_static_class("T", "Keys").unwrap();
        let key = keys.add_field(Field::new(
            FieldFlags::Private | FieldFlags::Static | FieldFlags::InitOnly,
            "key",
            FieldSig { ty: TypeSig::INT32 },
        ));
        let other = keys.add_field(Field::new(
            FieldFlags::Private | FieldFlags::Static | FieldFlags::InitOnly,
            "other",
            FieldSig { ty: TypeSig::INT32 },
        ));
        // static int Read(int which) => which == 0 ? key : other;
        let signature = || MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]);
        let read = keys.add_method(Method::public_static("Read", signature()).with_body(
            Emitter::build(|e| {
                let second = e.label();
                e.ldarg(0);
                e.branch(OpCode::Brtrue, second);
                e.ldsfld(key.clone()).ret();
                e.mark(second);
                e.ldsfld(other.clone()).ret();
            }),
        ));
        let callers = module.add_static_class("T", "Callers").unwrap();
        let outer = callers.add_method(Method::public_static("Outer", signature()).with_body(
            Emitter::build(|e| {
                e.ldarg(0).call(read.clone()).ret();
            }),
        ));
        let mut statics = StaticStore::new();
        statics.mark_initialized(&keys);
        statics.set(&key, Value::I32(5));
        statics.set(&other, Value::I32(6));
        let initialized = Initialized {
            statics: &mut statics,
            is_invariant: &|_| true,
            host: Host::default(),
        };
        let body = outer.get().body.clone().unwrap();
        let evaluated = evaluate(&body, &[Value::I32(0)], Some(initialized), None).unwrap();
        assert_eq!(evaluated.value, Value::I32(5));
        // Only the path taken: `other` was never read.
        assert_eq!(evaluated.statics_read, [StaticField::new(key)]);
        assert_eq!(evaluated.types_used, std::slice::from_ref(&keys));
        assert_eq!(
            evaluated.owners_of_statics_read().collect::<Vec<_>>(),
            [keys]
        );
    }
}
