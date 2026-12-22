//! Combined delegates and events, as .NET 9 runs them:
//!
//! ```csharp
//! delegate int Counter();
//! static int log;
//! static int A() { log = log * 10 + 1; return 1; }  // B: 2, C: 3
//! class Hub {
//!     public event Counter Changed;   // add/remove: Combine/Remove in a CompareExchange loop
//!     public int Raise() => Changed?.Invoke() ?? -1;
//! }
//! ```

use hao::dotnet::il::{Emitter, MemberToken, OpCode};
use hao::prelude::well_known::{
    DelegateMethod as D, InterlockedMethod, ObjectMethod, SystemType, TypeMethod,
};
use hao::prelude::*;
use hao_vm::{Run, StaticStore, Value, VmError, VmOptions};

struct Fixture {
    module: Module,
    holder: Entry<TypeDef>,
    counter: Entry<TypeDef>,
    counter_ctor: Entry<Method>,
    invoke: Entry<Method>,
    log: Entry<Field>,
    /// `A`, `B`, `C`.
    handlers: Vec<Entry<Method>>,
}

impl Fixture {
    fn new() -> Self {
        let mut module = Module::new("Events", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let counter = module
            .add_delegate(
                "Events",
                "Counter",
                MethodSig::new_instance(TypeSig::INT32, vec![]),
            )
            .unwrap();
        let find = |wanted: &str| {
            counter
                .get()
                .methods
                .iter()
                .find(|m| m.get().name == wanted)
                .unwrap()
                .clone()
        };
        let (counter_ctor, invoke) = (find(".ctor"), find("Invoke"));
        let holder = module.add_static_class("Events", "Holder").unwrap();
        let log = holder.add_field(Field::public_static("log", FieldSig::new(TypeSig::INT32)));
        let handlers = (1..=3)
            .map(|k| {
                let log = log.clone();
                let name = ["A", "B", "C"][k as usize - 1];
                holder.add_method(
                    Method::public_static(name, MethodSig::new_static(TypeSig::INT32, vec![]))
                        .with_body(Emitter::build(move |e| {
                            e.ldsfld(log.clone()).ldc_i4(10).op(OpCode::Mul).ldc_i4(k);
                            e.op(OpCode::Add).stsfld(log).ldc_i4(k).ret();
                        })),
                )
            })
            .collect();
        Fixture {
            module,
            holder,
            counter,
            counter_ctor,
            invoke,
            log,
            handlers,
        }
    }

    fn counter_sig(&self) -> TypeSig {
        TypeSig::Class(TypeDefOrRef::TypeDef(self.counter.clone()))
    }

    /// Pushes `new Counter(handler)`.
    fn delegate(&self, e: &mut Emitter, handler: usize) {
        e.op(OpCode::Ldnull)
            .ldftn(self.handlers[handler].clone())
            .newobj(self.counter_ctor.clone());
    }

    fn call(&mut self, method: D) -> MemberToken {
        self.module.import_well_known_method(method).unwrap()
    }

    /// Runs `static <ret> Entry() { <body> }` with `log` starting at 0.
    fn run(
        &mut self,
        ret: TypeSig,
        body: impl FnOnce(&mut Self, &mut Emitter),
    ) -> Result<Value, VmError> {
        let mut emit = Emitter::new();
        let log = self.log.clone();
        emit.ldc_i4(0).stsfld(log);
        body(self, &mut emit);
        let entry = self.holder.add_method(
            Method::public_static("Entry", MethodSig::new_static(ret, vec![]))
                .with_body(emit.finish()),
        );
        Run::method(&entry)
            .statics(&mut StaticStore::new())
            .options(VmOptions::default())
            .explained()
    }

    /// `log * 10 + <the value on the stack>`: the handlers' order and the
    /// last result, as one number.
    fn with_log(&self, e: &mut Emitter) {
        let result = e.declare_local(TypeSig::INT32);
        e.stloc(result)
            .ldsfld(self.log.clone())
            .ldc_i4(10)
            .op(OpCode::Mul)
            .ldloc(result);
        e.op(OpCode::Add).ret();
    }
}

/// An event's `add_X` or `remove_X` accessor, as C# compiles it:
/// ```text
/// var seen = this.X;
/// do { var was = seen; var next = (Counter)Delegate.Combine(was, value);
///      seen = Interlocked.CompareExchange(ref this.X, next, was); } while (seen != was);
/// ```
fn accessor(
    f: &mut Fixture,
    hub: &Entry<TypeDef>,
    field: &Entry<Field>,
    name: &str,
    combine: D,
) -> Entry<Method> {
    let counter = f.counter_sig();
    let change = f.call(combine);
    let exchange = f
        .module
        .import_well_known_method_generic(
            InterlockedMethod::CompareExchangeT,
            &[],
            std::slice::from_ref(&counter),
        )
        .unwrap();
    let cast = TypeDefOrRef::TypeDef(f.counter.clone());
    let field = field.clone();
    hub.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::HideBySig | MethodFlags::SpecialName,
            name,
            MethodSig::new_instance(TypeSig::VOID, vec![counter.clone()]),
        )
        .with_body(Emitter::build(move |e| {
            let seen = e.declare_local(counter.clone());
            let was = e.declare_local(counter.clone());
            let next = e.declare_local(counter);
            let again = e.label();
            e.ldarg(0).ldfld(field.clone()).stloc(seen);
            e.mark(again);
            e.ldloc(seen).stloc(was);
            e.ldloc(was)
                .ldarg(1)
                .call(change)
                .castclass(cast)
                .stloc(next);
            e.ldarg(0)
                .ldflda(field)
                .ldloc(next)
                .ldloc(was)
                .call(exchange)
                .stloc(seen);
            e.ldloc(seen).ldloc(was).branch(OpCode::Bne_Un, again);
            e.ret();
        })),
    )
}

/// The `Hub` class: its constructor, `add_Changed`, `remove_Changed` and
/// `Raise`.
fn hub(f: &mut Fixture) -> [Entry<Method>; 4] {
    let object = f.module.corlib_type(SystemType::Object).unwrap();
    let object_ctor = f
        .module
        .import_well_known_method(ObjectMethod::Ctor)
        .unwrap();
    let hub = f.module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "Events",
        "Hub",
        Some(object),
    ));
    let changed = hub.add_field(Field::new(
        FieldFlags::Private,
        "Changed",
        FieldSig::new(f.counter_sig()),
    ));
    let ctor = hub.add_method(
        Method::new(
            MethodFlags::Public
                | MethodFlags::HideBySig
                | MethodFlags::SpecialName
                | MethodFlags::RTSpecialName,
            ".ctor",
            MethodSig::new_instance(TypeSig::VOID, vec![]),
        )
        .with_body(Emitter::build(|e| {
            e.ldarg(0).call(object_ctor).ret();
        })),
    );
    let add = accessor(f, &hub, &changed, "add_Changed", D::Combine);
    let remove = accessor(f, &hub, &changed, "remove_Changed", D::Remove);
    let invoke = f.invoke.clone();
    let raise = hub.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::HideBySig,
            "Raise",
            MethodSig::new_instance(TypeSig::INT32, vec![]),
        )
        .with_body(Emitter::build(move |e| {
            let some = e.label();
            e.ldarg(0)
                .ldfld(changed.clone())
                .op(OpCode::Dup)
                .branch(OpCode::Brtrue, some);
            e.op(OpCode::Pop).ldc_i4(-1).ret();
            e.mark(some);
            e.callvirt(invoke).ret();
        })),
    );
    [ctor, add, remove, raise]
}

#[test]
fn an_event_calls_its_handlers_in_order() {
    // hub.Changed += A; += B; += C; -= B; return log * 10 + hub.Raise();
    let mut f = Fixture::new();
    let [ctor, add, remove, raise] = hub(&mut f);
    let value = f.run(TypeSig::INT32, |f, e| {
        let hub = e.declare_local(TypeSig::OBJECT);
        e.newobj(ctor).stloc(hub);
        for handler in 0..3 {
            e.ldloc(hub);
            f.delegate(e, handler);
            e.callvirt(add.clone());
        }
        e.ldloc(hub);
        f.delegate(e, 1);
        e.callvirt(remove.clone());
        e.ldloc(hub).callvirt(raise);
        f.with_log(e);
    });
    // A then C ran (log 13), and C's 3 came back.
    assert_eq!(value.ok(), Some(Value::I32(133)));
}

#[test]
fn removing_every_handler_leaves_null() {
    let mut f = Fixture::new();
    let [ctor, add, remove, raise] = hub(&mut f);
    let value = f.run(TypeSig::INT32, |f, e| {
        let hub = e.declare_local(TypeSig::OBJECT);
        e.newobj(ctor).stloc(hub);
        e.ldloc(hub);
        f.delegate(e, 0);
        e.callvirt(add);
        e.ldloc(hub);
        f.delegate(e, 0);
        e.callvirt(remove);
        e.ldloc(hub).callvirt(raise).ret();
    });
    assert_eq!(value.ok(), Some(Value::I32(-1)));
}

/// Pushes `Delegate.Combine` of the handlers named by `handlers`, in order.
fn combined(f: &mut Fixture, e: &mut Emitter, handlers: &[usize]) {
    let combine = f.call(D::Combine);
    f.delegate(e, handlers[0]);
    for &handler in &handlers[1..] {
        f.delegate(e, handler);
        e.call(combine.clone());
    }
}

#[test]
fn remove_takes_the_last_run() {
    // As measured: Remove(A+B+A+B, A+B) is A+B; Remove(A+B+C+A, A) is A+B+C;
    // Remove(A+B+C, A+C) is the source itself.
    let cases: [(&[usize], &[usize], i32); 3] = [
        (&[0, 1, 0, 1], &[0, 1], 122),
        (&[0, 1, 2, 0], &[0], 1233),
        (&[0, 1, 2], &[0, 2], 1233),
    ];
    for (source, removed, want) in cases {
        let mut f = Fixture::new();
        let invoke = f.invoke.clone();
        let cast = TypeDefOrRef::TypeDef(f.counter.clone());
        let value = f.run(TypeSig::INT32, |f, e| {
            let remove = f.call(D::Remove);
            combined(f, e, source);
            combined(f, e, removed);
            e.call(remove).castclass(cast).callvirt(invoke);
            f.with_log(e);
        });
        assert_eq!(
            value.ok(),
            Some(Value::I32(want)),
            "{source:?} - {removed:?}"
        );
    }
}

#[test]
fn remove_and_combine_keep_references() {
    let mut f = Fixture::new();
    // Remove(A+B, A) is B itself; Combine(null, B) is B itself.
    let value = f.run(TypeSig::BOOL, |f, e| {
        let (combine, remove) = (f.call(D::Combine), f.call(D::Remove));
        let a = e.declare_local(TypeSig::OBJECT);
        let b = e.declare_local(TypeSig::OBJECT);
        f.delegate(e, 0);
        e.stloc(a);
        f.delegate(e, 1);
        e.stloc(b);
        e.ldloc(a)
            .ldloc(b)
            .call(combine.clone())
            .ldloc(a)
            .call(remove);
        e.ldloc(b).op(OpCode::Ceq);
        e.op(OpCode::Ldnull)
            .ldloc(b)
            .call(combine)
            .ldloc(b)
            .op(OpCode::Ceq);
        e.op(OpCode::And).ret();
    });
    assert_eq!(value.ok(), Some(Value::I32(1)));
}

#[test]
fn equality_compares_the_lists() {
    let mut f = Fixture::new();
    // new Counter(A) == new Counter(A); A+B == A+B; A != A+B.
    let value = f.run(TypeSig::INT32, |f, e| {
        let equal = f.call(D::op_Equality);
        f.delegate(e, 0);
        f.delegate(e, 0);
        e.call(equal.clone());
        combined(f, e, &[0, 1]);
        combined(f, e, &[0, 1]);
        e.call(equal.clone());
        f.delegate(e, 0);
        combined(f, e, &[0, 1]);
        e.call(equal);
        // 1, 1, 0 → 110
        let last = e.declare_local(TypeSig::INT32);
        let mid = e.declare_local(TypeSig::INT32);
        e.stloc(last).stloc(mid).ldc_i4(100).op(OpCode::Mul);
        e.ldloc(mid)
            .ldc_i4(10)
            .op(OpCode::Mul)
            .op(OpCode::Add)
            .ldloc(last)
            .op(OpCode::Add)
            .ret();
    });
    assert_eq!(value.ok(), Some(Value::I32(110)));
}

#[test]
fn invocation_list_type_and_casts() {
    let mut f = Fixture::new();
    // (A+B+C).GetInvocationList().Length
    let value = f.run(TypeSig::INT32, |f, e| {
        let list = f.call(D::GetInvocationList);
        combined(f, e, &[0, 1, 2]);
        e.callvirt(list).op(OpCode::Ldlen).op(OpCode::Conv_I4).ret();
    });
    assert_eq!(value.ok(), Some(Value::I32(3)));
    // (A+B).GetType() == typeof(Counter), and it is a MulticastDelegate.
    let counter = TypeDefOrRef::TypeDef(f.counter.clone());
    let value = f.run(TypeSig::BOOL, |f, e| {
        let get_type = f
            .module
            .import_well_known_method(ObjectMethod::GetType)
            .unwrap();
        let from_handle = f
            .module
            .import_well_known_method(TypeMethod::GetTypeFromHandle)
            .unwrap();
        let equal = f
            .module
            .import_well_known_method(TypeMethod::op_Equality)
            .unwrap();
        let multicast = f.module.corlib_type(SystemType::MulticastDelegate).unwrap();
        combined(f, e, &[0, 1]);
        e.callvirt(get_type)
            .ldtoken(counter.clone())
            .call(from_handle)
            .call(equal);
        combined(f, e, &[0, 1]);
        e.isinst(multicast)
            .op(OpCode::Ldnull)
            .op(OpCode::Cgt_Un)
            .op(OpCode::And)
            .ret();
    });
    assert_eq!(value.ok(), Some(Value::I32(1)));
}

#[test]
fn a_throwing_handler_stops_the_rest() {
    // try { (Thrower + A)(); } catch { } return log;  → A never ran
    let mut f = Fixture::new();
    let exception = f.module.corlib_type(SystemType::Exception).unwrap();
    let exception_ctor = f
        .module
        .import_well_known_method(hao::prelude::well_known::ExceptionMethod::New)
        .unwrap();
    let thrower = f.holder.add_method(
        Method::public_static("Throw", MethodSig::new_static(TypeSig::INT32, vec![])).with_body(
            Emitter::build(move |e| {
                e.newobj(exception_ctor).op(OpCode::Throw);
            }),
        ),
    );
    let invoke = f.invoke.clone();
    let counter_ctor = f.counter_ctor.clone();
    let log = f.log.clone();
    let value = f.run(TypeSig::INT32, |f, e| {
        let combine = f.call(D::Combine);
        e.try_catch(
            exception,
            |e| {
                e.op(OpCode::Ldnull).ldftn(thrower).newobj(counter_ctor);
                f.delegate(e, 0);
                e.call(combine).callvirt(invoke).op(OpCode::Pop);
            },
            |e| {
                e.op(OpCode::Pop);
            },
        );
        e.ldsfld(log).ret();
    });
    assert_eq!(value.ok(), Some(Value::I32(0)));
}
