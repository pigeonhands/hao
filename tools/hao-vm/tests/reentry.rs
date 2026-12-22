//! Intrinsics that call back into the run: a handler runs a delegate it was
//! handed, or the receiver's in-module override of a virtual, and an
//! exception the callback throws leaves the call like one from IL.

use hao::dotnet::il::{Emitter, MemberToken, OpCode};
use hao::prelude::well_known::{
    InvalidOperationExceptionMethod, ObjectMethod, StringMethod, SystemType, WellKnownField,
    WellKnownMethod,
};
use hao::prelude::*;
use hao_vm::{
    DefaultIntrinsics, Host, Intrinsic, IntrinsicCall, Intrinsics, Invoked, Run, StaticStore,
    Value, VmOptions, VmWarning,
};

/// What the test handler does with `Object.ReferenceEquals(a, b)`.
#[derive(Clone, Copy)]
enum Mode {
    /// Runs the delegate `a` on `b` and answers its result.
    Invoke,
    /// Runs `a`'s `ToString` override and answers its result, or
    /// `"no override"`.
    Override,
    /// Runs the delegate `a` on `b`, then declines the call.
    InvokeThenDecline,
}

struct CallsBack {
    mode: Mode,
    default: DefaultIntrinsics<'static>,
}

fn answer(invoked: Invoked) -> Intrinsic {
    match invoked {
        Invoked::Value(value) => Intrinsic::Value(value),
        Invoked::Threw(thrown) => Intrinsic::Threw(thrown),
        Invoked::NoOverride => Intrinsic::Value(Value::Str("no override".into())),
        Invoked::Void | Invoked::Unevaluable => Intrinsic::Unevaluable,
    }
}

impl Intrinsics for CallsBack {
    fn call(&self, method: WellKnownMethod, call: &mut IntrinsicCall<'_>) -> Intrinsic {
        if method != WellKnownMethod::Object(ObjectMethod::ReferenceEquals) {
            return self.default.call(method, call);
        }
        let [a, b] = <[Value; 2]>::try_from(call.pop_args()).unwrap();
        match self.mode {
            Mode::Invoke => answer(call.invoke_delegate(&a, &[b])),
            Mode::Override => {
                answer(call.call_override(&a, WellKnownMethod::Object(ObjectMethod::ToString), &[]))
            }
            Mode::InvokeThenDecline => {
                call.invoke_delegate(&a, &[b]);
                Intrinsic::Unhandled
            }
        }
    }

    fn construct(&self, method: WellKnownMethod, call: &mut IntrinsicCall<'_>) -> Intrinsic {
        self.default.construct(method, call)
    }

    fn static_field(&self, field: WellKnownField) -> Intrinsic {
        self.default.static_field(field)
    }
}

fn run(mode: Mode, method: &Entry<Method>) -> (Option<Value>, Vec<VmWarning>) {
    let intrinsics = CallsBack {
        mode,
        default: DefaultIntrinsics::SANDBOXED,
    };
    let opts = VmOptions {
        host: Host {
            intrinsics: &intrinsics,
            ..Host::default()
        },
        ..VmOptions::default()
    };
    let (value, report) = Run::method(method)
        .statics(&mut StaticStore::new())
        .options(opts)
        .reported()
        .unwrap();
    (value, report.warnings)
}

/// A module with `delegate object Callback(object o)`, a holder class, and
/// `Object.ReferenceEquals` (the call the handler takes over).
struct Fixture {
    module: Module,
    holder: Entry<TypeDef>,
    callback_ctor: Entry<Method>,
    reference_equals: MemberToken,
}

fn fixture() -> Fixture {
    let mut module = Module::new("Reentry", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let callback = module
        .add_delegate(
            "Reentry",
            "Callback",
            MethodSig::new_instance(TypeSig::OBJECT, vec![TypeSig::OBJECT]),
        )
        .unwrap();
    let callback_ctor = callback
        .get()
        .methods
        .iter()
        .find(|m| m.get().name == ".ctor")
        .unwrap()
        .clone();
    let reference_equals = module
        .import_well_known_method(ObjectMethod::ReferenceEquals)
        .unwrap();
    let holder = module.add_static_class("Reentry", "Holder").unwrap();
    Fixture {
        module,
        holder,
        callback_ctor,
        reference_equals,
    }
}

impl Fixture {
    fn add(&self, name: &str, params: Vec<TypeSig>, body: MethodBody) -> Entry<Method> {
        self.holder.add_method(
            Method::public_static(name, MethodSig::new_static(TypeSig::OBJECT, params))
                .with_body(body),
        )
    }

    /// `static object Entry() => ReferenceEquals(new Callback(target), argument);`
    fn entry_calling(&self, target: &Entry<Method>, argument: &str) -> Entry<Method> {
        let (ctor, target, call) = (
            self.callback_ctor.clone(),
            target.clone(),
            self.reference_equals.clone(),
        );
        let argument = argument.to_owned();
        self.add(
            "Entry",
            vec![],
            Emitter::build(move |e| {
                e.op(OpCode::Ldnull).ldftn(target).newobj(ctor);
                e.ldstr(&argument).call(call).ret();
            }),
        )
    }
}

#[test]
fn a_handler_runs_an_in_module_delegate() {
    // static object Shout(object o) => (string)o + "!";
    let mut f = fixture();
    let string = f.module.corlib_type(SystemType::String).unwrap();
    let concat = f
        .module
        .import_well_known_method(StringMethod::Concat2)
        .unwrap();
    let shout = f.add(
        "Shout",
        vec![TypeSig::OBJECT],
        Emitter::build(move |e| {
            e.ldarg(0).castclass(string).ldstr("!").call(concat).ret();
        }),
    );
    let entry = f.entry_calling(&shout, "hi");
    let (value, warnings) = run(Mode::Invoke, &entry);
    assert_eq!(value, Some(Value::Str("hi!".into())));
    assert!(warnings.is_empty(), "{warnings:?}");
}

#[test]
fn an_exception_from_a_callback_reaches_the_caller_s_catch() {
    // static int Log;
    // static object Boom(object o) {
    //     try { throw new InvalidOperationException("boom"); }
    //     finally { Log = Log * 10 + 1; }
    // }
    // static object Entry() {
    //     Log = 0;
    //     try { ReferenceEquals(new Callback(Boom), "x"); }
    //     catch (InvalidOperationException) { Log = Log * 10 + 2; }
    //     return Log;
    // }
    let mut f = fixture();
    let log = f.holder.add_field(Field::new(
        FieldFlags::Public | FieldFlags::Static,
        "Log",
        FieldSig { ty: TypeSig::INT32 },
    ));
    let new_invalid_operation = f
        .module
        .import_well_known_method(InvalidOperationExceptionMethod::NewMessage)
        .unwrap();
    let invalid_operation = f
        .module
        .corlib_type(SystemType::InvalidOperationException)
        .unwrap();
    let log_in_boom = log.clone();
    let log_in_entry = log.clone();
    let boom = f.add(
        "Boom",
        vec![TypeSig::OBJECT],
        Emitter::build(move |e| {
            let (start, handler, end) = (e.label(), e.label(), e.label());
            e.mark(start);
            e.ldstr("boom").newobj(new_invalid_operation);
            e.op(OpCode::Throw);
            e.mark(handler);
            append(e, &log_in_boom, 1);
            e.op(OpCode::Endfinally);
            e.mark(end);
            e.op(OpCode::Ldnull).ret();
            e.exception_handler(None, start, handler, handler, end);
        }),
    );
    let int = f.module.corlib_type(SystemType::Int32).unwrap();
    let (ctor, call) = (f.callback_ctor.clone(), f.reference_equals.clone());
    let entry = f.add(
        "Entry",
        vec![],
        Emitter::build(move |e| {
            e.ldc_i4(0).stsfld(log.clone());
            e.try_catch(
                invalid_operation,
                |e| {
                    e.op(OpCode::Ldnull).ldftn(boom).newobj(ctor);
                    e.ldstr("x").call(call).pop();
                },
                |e| {
                    e.pop();
                    append(e, &log_in_entry, 2);
                },
            );
            e.ldsfld(log).box_(int).ret();
        }),
    );
    let (value, _) = run(Mode::Invoke, &entry);
    let Some(Value::Boxed(boxed)) = value else {
        panic!("expected a boxed int, got {value:?}");
    };
    // The callee's finally ran, then the caller's catch.
    assert_eq!(boxed.value, Value::I32(12));
}

/// `log = log * 10 + digit;`
fn append(e: &mut Emitter, log: &Entry<Field>, digit: i32) {
    e.ldsfld(log.clone())
        .ldc_i4(10)
        .op(OpCode::Mul)
        .ldc_i4(digit)
        .op(OpCode::Add)
        .stsfld(log.clone());
}

/// `class <name> { <ToString override returning "named", when overridden> }`
fn class(f: &mut Fixture, name: &str, overridden: bool) -> MemberToken {
    let object = f.module.corlib_type(SystemType::Object).unwrap();
    let ty = f.module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "Reentry",
        name,
        Some(object),
    ));
    let ctor = ty.add_method(
        Method::new(
            MethodFlags::Public
                | MethodFlags::HideBySig
                | MethodFlags::SpecialName
                | MethodFlags::RTSpecialName,
            ".ctor",
            MethodSig::new_instance(TypeSig::VOID, vec![]),
        )
        .with_body(Emitter::build(|e| {
            e.ret();
        })),
    );
    if overridden {
        ty.add_method(
            Method::new(
                MethodFlags::Public | MethodFlags::HideBySig | MethodFlags::Virtual,
                "ToString",
                MethodSig::new_instance(TypeSig::STRING, vec![]),
            )
            .with_body(Emitter::build(|e| {
                e.ldstr("named").ret();
            })),
        );
    }
    MemberToken::Method(ctor)
}

#[test]
fn a_handler_runs_an_override_or_learns_there_is_none() {
    let mut f = fixture();
    let named = class(&mut f, "Named", true);
    let plain = class(&mut f, "Plain", false);
    let call = f.reference_equals.clone();
    let entry = |ctor: MemberToken| {
        let call = call.clone();
        f.add(
            "Entry",
            vec![],
            Emitter::build(move |e| {
                e.newobj(ctor).op(OpCode::Ldnull).call(call).ret();
            }),
        )
    };
    let (value, _) = run(Mode::Override, &entry(named));
    assert_eq!(value, Some(Value::Str("named".into())));
    let (value, _) = run(Mode::Override, &entry(plain));
    assert_eq!(value, Some(Value::Str("no override".into())));
}

#[test]
fn declining_after_a_callback_is_reported() {
    let f = fixture();
    let echo = f.add(
        "Echo",
        vec![TypeSig::OBJECT],
        Emitter::build(|e| {
            e.ldarg(0).ret();
        }),
    );
    let entry = f.entry_calling(&echo, "x");
    let (_, warnings) = run(Mode::InvokeThenDecline, &entry);
    assert!(
        matches!(
            warnings.as_slice(),
            [VmWarning::UnhandledAfterCallback {
                method: WellKnownMethod::Object(ObjectMethod::ReferenceEquals)
            }]
        ),
        "{warnings:?}"
    );
}
