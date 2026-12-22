//! Replacing a call by the value one evaluation of it returned.
//!
//! Whether a call is a function of its arguments alone is the interpreter's
//! to say: [`evaluate`] runs it under [`Purity::ArgumentsOnly`], which gives
//! no value once the run writes a static, writes storage it was handed,
//! reads a static that can change, or does anything a strict run refuses.
//!
//! A run can't see what lies outside it, and that is decided here:
//!
//! - which arguments a run may be handed ([`are_plain_data`]): a pointer
//!   into the caller's frame names storage the run doesn't have, and an
//!   object or delegate brings code along that [`TypesTouched`] can't name;
//! - which type initializers the call may be the first to run
//!   ([`TypesTouched`]): they ran, or didn't, before the evaluation started,
//!   so whether the replacement drops something they do, and whether the
//!   statics hold their final values where the call stands, depends on the
//!   module around the call;
//! - which statics hold the same value at every call
//!   ([`Initialized::is_invariant`]): that depends on every other body of the
//!   module, and on other assemblies.

use std::collections::HashSet;

use hao::dotnet::entries::{Entry, Method, TypeDef};
use hao::dotnet::il::{MemberToken, MethodBody, OpCode, Operand};
use hao_vm::Purity;

use crate::engine::callees::Reachable;
use crate::engine::interp::{self, Host, RunCache, StaticField, StaticStore, VmError, VmOptions};
use crate::engine::type_init;
use crate::engine::value::Value;

/// Whether every argument is plain data: `null`, a number, a string, or an
/// array of plain data.
///
/// A run may be handed an array: it gives no value when it writes one. A
/// pointer to a local or argument of the caller means nothing inside the
/// run, and an object or delegate decides which methods a call on it enters.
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
    /// Whether a static that isn't `initonly` holds its initialized value at
    /// every call.
    pub(crate) is_invariant: &'a dyn Fn(&StaticField) -> bool,
    /// What the run reaches the module's resources through.
    pub(crate) host: Host<'a>,
}

/// Runs `body` with `arguments` as a function of them alone: the value it
/// returns, or why the call can't be replaced by one.
///
/// Without `initialized` the run has no statics: one it reads is unknown.
/// `run_cache` keeps metadata lookups between runs of one module.
pub(crate) fn evaluate(
    body: &MethodBody,
    arguments: &[Value],
    initialized: Option<Initialized<'_>>,
    run_cache: Option<&mut RunCache>,
) -> Result<Value, VmError> {
    let mut run = interp::Run::body(body).args(arguments);
    let mut options = VmOptions {
        purity: Purity::ArgumentsOnly,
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
    run.options(options).explained()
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

/// How many methods [`TypesTouched::by_call_of`] looks at before giving up.
const VISITED_LIMIT: usize = 256;

/// The types whose initialization a call may be the first to cause.
#[derive(Default)]
pub(crate) struct TypesTouched {
    /// The types with a method the call may enter, when entering one is what
    /// may run the type's `.cctor`.
    pub(crate) entered: HashSet<Entry<TypeDef>>,
    /// The types with a static a body the call may enter names.
    pub(crate) statics_named: HashSet<Entry<TypeDef>>,
}

impl TypesTouched {
    /// Collects them over every body a call of `method` may enter;
    /// `delegate_targets` are the methods a delegate that wasn't made during
    /// the call may enter.
    ///
    /// `None` when they can't all be named: past the reachability limit, when
    /// a body may dispatch to an in-module method chosen at run time, or when
    /// one names a static of a generic instantiation or of another assembly.
    #[allow(clippy::mutable_key_type)] // Entry hashes by pointer identity.
    pub(crate) fn by_call_of(
        method: &Entry<Method>,
        delegate_targets: Option<&DelegateTargets>,
    ) -> Option<Self> {
        let mut touched = Self::default();
        let mut visited: HashSet<Entry<Method>> = HashSet::new();
        let mut roots = vec![method.clone()];
        let mut delegates_followed = false;
        while let Some(root) = roots.pop() {
            if visited.contains(&root) {
                continue;
            }
            let reachable = Reachable::from(&root)?;
            if reachable.may_enter_unnamed_methods() {
                return None;
            }
            if reachable.invokes_delegate && !delegates_followed {
                delegates_followed = true;
                if let Some(delegate_targets) = delegate_targets {
                    roots.extend(delegate_targets.methods.iter().cloned());
                }
            }
            for reached in &reachable.methods {
                touched.note(reached)?;
            }
            visited.extend(reachable.methods);
            if visited.len() > VISITED_LIMIT {
                return None;
            }
        }
        Some(touched)
    }

    /// Whether every one of them satisfies `is_unobservable`.
    pub(crate) fn all(&self, is_unobservable: impl Fn(&Entry<TypeDef>) -> bool) -> bool {
        self.entered
            .iter()
            .chain(&self.statics_named)
            .all(is_unobservable)
    }

    /// Adds what `method`'s own body touches.
    fn note(&mut self, method: &Entry<Method>) -> Option<()> {
        let method = method.get();
        let Some(body) = method.body.as_ref() else {
            return Some(());
        };
        if let Some(owner) = method.declaring_type.upgrade() {
            if type_init::runs_initializer_when_called(&owner.get()) {
                self.entered.insert(owner);
            }
        }
        for instruction in &body.instructions {
            if !matches!(
                instruction.opcode,
                OpCode::Ldsfld | OpCode::Ldsflda | OpCode::Stsfld
            ) {
                continue;
            }
            let Operand::Token(MemberToken::Field(field)) = &instruction.operand else {
                return None;
            };
            self.statics_named
                .insert(field.get().declaring_type.upgrade()?);
        }
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hao::dotnet::entries::Field;
    use hao::dotnet::il::Emitter;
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
        evaluate(
            method.get().body.as_ref().unwrap(),
            arguments,
            initialized,
            None,
        )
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
    fn the_types_a_call_touches_are_collected_through_callees() {
        let mut module = Module::new("T", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let keys = module.add_static_class("T", "Keys").unwrap();
        let key = keys.add_field(Field::new(
            FieldFlags::Private | FieldFlags::Static,
            "key",
            FieldSig { ty: TypeSig::INT32 },
        ));
        keys.add_method(Method::new_cctor().with_body(Emitter::build(|e| {
            e.ldc_i4(5).stsfld(key.clone()).ret();
        })));
        let signature = || MethodSig::new_static(TypeSig::INT32, vec![]);
        let read = keys.add_method(Method::public_static("Read", signature()).with_body(
            Emitter::build(|e| {
                e.ldsfld(key.clone()).ret();
            }),
        ));
        let callers = module.add_static_class("T", "Callers").unwrap();
        let outer = callers.add_method(Method::public_static("Outer", signature()).with_body(
            Emitter::build(|e| {
                e.call(read.clone()).ret();
            }),
        ));
        let touched = TypesTouched::by_call_of(&outer, None).unwrap();
        assert!(touched.entered.contains(&keys));
        assert!(touched.statics_named.contains(&keys));
        assert!(!touched.entered.contains(&callers));
        assert!(touched.all(type_init::initializes_silently));
    }
}
