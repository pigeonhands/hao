//! The intrinsics handler: re-registering the default with another
//! environment, and a custom handler that answers some members itself and
//! passes the rest to the default.

use hao::dotnet::entries::well_known::{StringField, WellKnownField};
use hao::dotnet::il::{Emitter, MethodBody, OpCode};
use hao::prelude::well_known::{
    EnvironmentMethod, MathMethod, StringBuilderMethod, StringMethod, WellKnownMethod,
};
use hao::prelude::*;
use hao_vm::{
    DefaultIntrinsics, EnvProvider, Host, Intrinsic, IntrinsicCall, Intrinsics, Run, StaticStore,
    UnmodeledCall, Value, VmError, VmOptions, VmWarning,
};

fn module() -> Module {
    Module::new("I", ModuleKind::Dll, TargetRuntime::NetCore(9))
}

fn run(body: &MethodBody, intrinsics: &dyn Intrinsics) -> Option<Value> {
    let opts = VmOptions {
        host: Host {
            intrinsics,
            ..Host::default()
        },
        ..VmOptions::default()
    };
    Run::body(body)
        .statics(&mut StaticStore::new())
        .options(opts)
        .value()
}

/// Answers `Environment.MachineName`, `Math.Max` (as unmodeled), `new
/// StringBuilder()` and `String.Empty` itself; everything else goes to the
/// default.
struct Custom {
    default: DefaultIntrinsics<'static>,
}

impl Intrinsics for Custom {
    fn call(&self, method: WellKnownMethod, call: &mut IntrinsicCall<'_>) -> Intrinsic {
        match method {
            WellKnownMethod::Environment(EnvironmentMethod::GetMachineName) => {
                Intrinsic::Value(Value::Str("build-box".into()))
            }
            WellKnownMethod::Math(MathMethod::MaxI32) => Intrinsic::Unhandled,
            _ => self.default.call(method, call),
        }
    }

    fn construct(&self, method: WellKnownMethod, call: &mut IntrinsicCall<'_>) -> Intrinsic {
        match method {
            WellKnownMethod::StringBuilder(StringBuilderMethod::NewStr) => {
                let [text] = <[Value; 1]>::try_from(call.pop_args()).unwrap();
                Intrinsic::Value(Value::Str(
                    format!("built from {}", text.as_str().unwrap().to_string_lossy()).into(),
                ))
            }
            _ => self.default.construct(method, call),
        }
    }

    fn static_field(&self, field: WellKnownField) -> Intrinsic {
        match field {
            WellKnownField::String(StringField::Empty) => Intrinsic::Value(Value::Str("E".into())),
            _ => self.default.static_field(field),
        }
    }
}

const CUSTOM: Custom = Custom {
    default: DefaultIntrinsics::SANDBOXED,
};

#[test]
fn the_default_takes_another_environment() {
    struct Eight;
    impl EnvProvider for Eight {
        fn processor_count(&self) -> i32 {
            8
        }
    }
    let mut module = module();
    let count = module
        .import_well_known_method(EnvironmentMethod::GetProcessorCount)
        .unwrap();
    let body = Emitter::build(move |e| {
        e.call(count).ret();
    });
    assert_eq!(
        run(&body, &DefaultIntrinsics::SANDBOXED),
        Some(Value::I32(1))
    );
    let intrinsics = DefaultIntrinsics::default().with_env(&Eight);
    assert_eq!(run(&body, &intrinsics), Some(Value::I32(8)));
}

#[test]
fn a_custom_handler_answers_a_method_and_passes_the_rest_on() {
    let mut module = module();
    let machine = module
        .import_well_known_method(EnvironmentMethod::GetMachineName)
        .unwrap();
    let concat = module
        .import_well_known_method(StringMethod::Concat2)
        .unwrap();
    // return Environment.MachineName + "!";
    let body = Emitter::build(move |e| {
        e.call(machine).ldstr("!").call(concat).ret();
    });
    // The default doesn't model the machine name, so nothing folds.
    assert_ne!(
        run(&body, &DefaultIntrinsics::SANDBOXED),
        Some(Value::Str("build-box!".into()))
    );
    // The custom handler answers it, and the default still folds the Concat.
    assert_eq!(run(&body, &CUSTOM), Some(Value::Str("build-box!".into())));
}

#[test]
fn an_unhandled_method_degrades_to_unknown() {
    let mut module = module();
    let max = module.import_well_known_method(MathMethod::MaxI32).unwrap();
    let body = Emitter::build(move |e| {
        e.ldc_i4(3).ldc_i4(4).call(max).ret();
    });
    assert_eq!(
        run(&body, &DefaultIntrinsics::SANDBOXED),
        Some(Value::I32(4))
    );
    assert_ne!(run(&body, &CUSTOM), Some(Value::I32(4)));
}

#[test]
fn a_custom_handler_replaces_a_constructor_and_a_field() {
    let mut module = module();
    let new = module
        .import_well_known_method(StringBuilderMethod::NewStr)
        .unwrap();
    let empty = module.import_well_known_field(StringField::Empty).unwrap();
    let concat = module
        .import_well_known_method(StringMethod::Concat2)
        .unwrap();
    // return (object)new StringBuilder("x") + string.Empty, via Concat(string, string)
    let body = Emitter::build(move |e| {
        e.ldstr("x").newobj(new).ldsfld(empty).call(concat).ret();
    });
    assert_eq!(
        run(&body, &CUSTOM),
        Some(Value::Str("built from xE".into()))
    );
}

/// Pops `Math.Max`'s arguments and pushes a value, then declines it.
struct PopsThenDeclines;

impl Intrinsics for PopsThenDeclines {
    fn call(&self, method: WellKnownMethod, call: &mut IntrinsicCall<'_>) -> Intrinsic {
        match method {
            WellKnownMethod::Math(MathMethod::MaxI32) => {
                call.pop_args();
                call.emu.push(Value::I32(99));
                Intrinsic::Unhandled
            }
            _ => DefaultIntrinsics::SANDBOXED.call(method, call),
        }
    }

    fn construct(&self, method: WellKnownMethod, call: &mut IntrinsicCall<'_>) -> Intrinsic {
        DefaultIntrinsics::SANDBOXED.construct(method, call)
    }

    fn static_field(&self, field: WellKnownField) -> Intrinsic {
        DefaultIntrinsics::SANDBOXED.static_field(field)
    }
}

#[test]
fn an_unhandled_answer_undoes_the_handlers_pops_and_pushes() {
    let mut module = module();
    let max = module.import_well_known_method(MathMethod::MaxI32).unwrap();
    // 7 stays under the call; Math.Max(3, 4) is dropped, so 7 is returned only
    // if the stack is exactly as the call found it.
    let body = Emitter::build(move |e| {
        e.ldc_i4(7)
            .ldc_i4(3)
            .ldc_i4(4)
            .call(max)
            .op(OpCode::Pop)
            .ret();
    });
    assert_eq!(run(&body, &PopsThenDeclines), Some(Value::I32(7)));
}

/// Answers `Math.Max` but takes one value too many: the caller's.
struct OverPops;

impl Intrinsics for OverPops {
    fn call(&self, method: WellKnownMethod, call: &mut IntrinsicCall<'_>) -> Intrinsic {
        match method {
            WellKnownMethod::Math(MathMethod::MaxI32) => {
                call.pop_args();
                call.emu.pop();
                Intrinsic::Value(Value::I32(4))
            }
            _ => DefaultIntrinsics::SANDBOXED.call(method, call),
        }
    }

    fn construct(&self, method: WellKnownMethod, call: &mut IntrinsicCall<'_>) -> Intrinsic {
        DefaultIntrinsics::SANDBOXED.construct(method, call)
    }

    fn static_field(&self, field: WellKnownField) -> Intrinsic {
        DefaultIntrinsics::SANDBOXED.static_field(field)
    }
}

#[test]
fn a_handler_that_miscounts_the_stack_is_reported_not_stopped() {
    let mut module = module();
    let max = module.import_well_known_method(MathMethod::MaxI32).unwrap();
    // return Math.Max(3, 4), with 7 under the call.
    let body = Emitter::build(move |e| {
        e.ldc_i4(7).ldc_i4(3).ldc_i4(4).call(max).ret();
    });
    let holder = module.add_static_class("I", "H").unwrap();
    let method = holder.add_method(
        Method::public_static("Max", MethodSig::new_static(TypeSig::INT32, vec![])).with_body(body),
    );
    let report = |intrinsics: &dyn Intrinsics| {
        let opts = VmOptions {
            host: Host {
                intrinsics,
                ..Host::default()
            },
            ..VmOptions::default()
        };
        Run::method(&method)
            .statics(&mut StaticStore::new())
            .options(opts)
            .reported()
            .unwrap()
    };
    // The default leaves the stack as the signature says: no warning.
    let (value, clean) = report(&DefaultIntrinsics::SANDBOXED);
    assert_eq!(value, Some(Value::I32(4)));
    assert!(clean.warnings.is_empty());
    // The over-popping handler still runs to its answer, and is reported.
    let (value, warned) = report(&OverPops);
    assert_eq!(value, Some(Value::I32(4)));
    assert_eq!(
        warned.warnings,
        [VmWarning::IntrinsicStackDepth {
            method: WellKnownMethod::Math(MathMethod::MaxI32),
            expected: 1,
            actual: 0,
        }]
    );
    assert_eq!(
        warned.warnings[0].to_string(),
        "intrinsic for System.Math::Max left the stack at depth 0, expected 1"
    );
}

#[test]
fn unmodeled_calls_name_catalog_methods_by_their_catalog_entry() {
    let mut module = module();
    let max = module.import_well_known_method(MathMethod::MaxI32).unwrap();
    let other = module
        .import_method(
            ("System", "Math"),
            "NotInTheCatalog",
            MethodSig::new_static(TypeSig::INT32, vec![]),
        )
        .unwrap();
    // CUSTOM declines Math.Max; `Math.NotInTheCatalog` isn't in the catalog.
    let body = Emitter::build(move |e| {
        e.ldc_i4(3)
            .ldc_i4(4)
            .call(max)
            .call(other)
            .op(OpCode::Add)
            .ret();
    });
    let holder = module.add_static_class("I", "H").unwrap();
    let method = holder.add_method(
        Method::public_static("F", MethodSig::new_static(TypeSig::INT32, vec![])).with_body(body),
    );
    let opts = VmOptions {
        host: Host {
            intrinsics: &CUSTOM,
            ..Host::default()
        },
        ..VmOptions::default()
    };
    let report = match Run::method(&method)
        .statics(&mut StaticStore::new())
        .options(opts)
        .reported()
    {
        Ok((_, report)) => report,
        Err(VmError::Unresolved(report)) => *report,
        Err(other) => panic!("{other}"),
    };
    assert_eq!(
        report.unmodeled_calls,
        [
            UnmodeledCall::WellKnown(WellKnownMethod::Math(MathMethod::MaxI32)),
            UnmodeledCall::Other("System.Math::NotInTheCatalog".into()),
        ]
    );
    assert_eq!(report.unmodeled_calls[0].to_string(), "System.Math::Max");
}

#[test]
fn an_unmodeled_call_in_a_loop_is_recorded_once() {
    // for (i = 0; i < 1000; i++) Math.NotInTheCatalog();
    let mut module = module();
    module.import_well_known_method(MathMethod::MaxI32).unwrap();
    let other = module
        .import_method(
            ("System", "Math"),
            "NotInTheCatalog",
            MethodSig::new_static(TypeSig::VOID, vec![]),
        )
        .unwrap();
    let body = Emitter::build(move |e| {
        let i = e.declare_local(TypeSig::INT32);
        e.ldc_i4(0).stloc(i);
        e.while_loop(
            |e| {
                e.ldloc(i).ldc_i4(1000).op(OpCode::Clt);
            },
            |e| {
                e.call(other.clone());
                e.ldloc(i).ldc_i4(1).op(OpCode::Add).stloc(i);
            },
        );
        e.ldloc(i).ret();
    });
    let holder = module.add_static_class("I", "H").unwrap();
    let method = holder.add_method(
        Method::public_static("F", MethodSig::new_static(TypeSig::INT32, vec![])).with_body(body),
    );
    let (value, report) = Run::method(&method)
        .statics(&mut StaticStore::new())
        .options(VmOptions::default())
        .reported()
        .unwrap();
    assert_eq!(value, Some(Value::I32(1000)));
    assert_eq!(
        report.unmodeled_calls,
        [UnmodeledCall::Other("System.Math::NotInTheCatalog".into())]
    );
}
