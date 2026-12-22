//! Execution limits and the configurable environment intrinsic.
//!
//! The interpreter must be safe to point at hostile/obfuscated input: a
//! non-terminating loop, runaway recursion, or a huge allocation each bail with
//! a typed [`VmError::LimitExceeded`] instead of hanging or exhausting memory.
//! And an environment-dependent value always reads as a constant: a fixed
//! default, or whatever the host's [`EnvProvider`] reports.

use hao::dotnet::il::{Emitter, Instruction, OpCode};
use hao::prelude::well_known::{EnvironmentMethod, SystemType, WellKnownMethod};
use hao::prelude::*;
use hao_vm::{
    DefaultIntrinsics, EnvProvider, Host, Limit, Run, StaticStore, Value, VmError, VmLimits,
    VmOptions,
};

fn tight(limits: VmLimits) -> VmOptions<'static> {
    VmOptions {
        limits,
        ..VmOptions::default()
    }
}

#[test]
fn step_budget_caps_a_nonterminating_loop() {
    let mut module = Module::new("Lim", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let holder = module.add_static_class("Lim", "H").unwrap();
    // static int Loop() { while (true) {} }  ->  L: br L
    let looper = holder.add_method(
        Method::public_static("Loop", MethodSig::new_static(TypeSig::INT32, vec![])).with_body(
            Emitter::build(|e| {
                let l = e.label();
                e.mark(l);
                e.branch(OpCode::Br, l);
            }),
        ),
    );

    let err = Run::method(&looper)
        .statics(&mut StaticStore::new())
        .options(tight(VmLimits {
            steps: 10_000,
            ..VmLimits::default()
        }))
        .explained()
        .unwrap_err();
    assert!(
        matches!(err, VmError::LimitExceeded(Limit::Steps)),
        "a non-terminating loop must hit the step budget, got {err:?}"
    );
}

#[test]
fn array_length_limit_caps_a_big_allocation() {
    let mut module = Module::new("Lim", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let int32 = module.corlib_type(SystemType::Int32).unwrap();
    let holder = module.add_static_class("Lim", "H").unwrap();
    // static int Big() => new int[100].Length;
    let big = holder.add_method(
        Method::public_static("Big", MethodSig::new_static(TypeSig::INT32, vec![])).with_body(
            Emitter::build(move |e| {
                e.ldc_i4(100);
                e.emit(Instruction::newarr(int32.clone()));
                e.op(OpCode::Ldlen);
                e.op(OpCode::Conv_I4);
                e.ret();
            }),
        ),
    );

    // A cap below the requested length must bail, not allocate.
    let err = Run::method(&big)
        .statics(&mut StaticStore::new())
        .options(tight(VmLimits {
            array_len: 10,
            ..VmLimits::default()
        }))
        .explained()
        .unwrap_err();
    assert!(
        matches!(err, VmError::LimitExceeded(Limit::ArrayLen)),
        "an over-cap newarr must hit the array-length limit, got {err:?}"
    );

    // With a generous cap the same method folds to the length.
    let ok = Run::method(&big)
        .statics(&mut StaticStore::new())
        .options(tight(VmLimits::default()))
        .explained();
    assert_eq!(ok.ok(), Some(Value::I32(100)));
}

#[test]
fn call_depth_limit_caps_runaway_recursion() {
    let mut module = Module::new("Lim", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let holder = module.add_static_class("Lim", "H").unwrap();
    // static int Rec(int n) => Rec(n + 1);  — never bottoms out.
    let rec = holder.add_method(
        Method::public_static(
            "Rec",
            MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]),
        )
        .with_body(Emitter::build(|e| {
            e.ret();
        })),
    );
    rec.get_mut().body = Some({
        let rec = rec.clone();
        Emitter::build(move |e| {
            e.ldarg(0);
            e.ldc_i4(1);
            e.op(OpCode::Add);
            e.emit(Instruction::call(rec.clone()));
            e.ret();
        })
    });

    let err = Run::method(&rec)
        .args(&[Value::I32(0)])
        .statics(&mut StaticStore::new())
        .options(tight(VmLimits {
            call_depth: 8,
            ..VmLimits::default()
        }))
        .explained()
        .unwrap_err();
    assert!(
        matches!(err, VmError::LimitExceeded(Limit::CallDepth)),
        "runaway recursion must hit the call-depth limit, got {err:?}"
    );
}

/// A host that reports a fixed processor count.
struct Cpus(i32);
impl EnvProvider for Cpus {
    fn processor_count(&self) -> i32 {
        self.0
    }
}

#[test]
fn processor_count_reads_the_environment_host() {
    let mut module = Module::new("Env", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let get_cpus = module
        .import_well_known_method(WellKnownMethod::Environment(
            EnvironmentMethod::GetProcessorCount,
        ))
        .unwrap();
    let holder = module.add_static_class("Env", "H").unwrap();
    // static int Cpus() => Environment.ProcessorCount;
    let cpus = holder.add_method(
        Method::public_static("Cpus", MethodSig::new_static(TypeSig::INT32, vec![])).with_body(
            Emitter::build(move |e| {
                e.emit(Instruction::call(get_cpus.clone()));
                e.ret();
            }),
        ),
    );

    // The default environment reports one processor.
    assert_eq!(
        Run::method(&cpus)
            .statics(&mut StaticStore::new())
            .options(VmOptions::default())
            .explained()
            .ok(),
        Some(Value::I32(1))
    );

    // A host's own environment reports its value.
    let provider = Cpus(8);
    let opts = VmOptions {
        host: Host {
            intrinsics: &DefaultIntrinsics::default().with_env(&provider),
            ..Host::default()
        },
        ..VmOptions::default()
    };
    assert_eq!(
        Run::method(&cpus)
            .statics(&mut StaticStore::new())
            .options(opts)
            .explained()
            .ok(),
        Some(Value::I32(8))
    );
}

#[test]
fn a_branch_on_the_processor_count_runs_by_default() {
    // The opaque-predicate shape: `if ((Environment.ProcessorCount | 1) != 0)`.
    let mut module = Module::new("Env", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let get_cpus = module
        .import_well_known_method(WellKnownMethod::Environment(
            EnvironmentMethod::GetProcessorCount,
        ))
        .unwrap();
    let holder = module.add_static_class("Env", "H").unwrap();
    let guarded = holder.add_method(
        Method::public_static("Guarded", MethodSig::new_static(TypeSig::INT32, vec![])).with_body(
            Emitter::build(move |e| {
                let real = e.label();
                e.emit(Instruction::call(get_cpus.clone()));
                e.ldc_i4(1);
                e.op(OpCode::Or);
                e.branch(OpCode::Brtrue, real);
                e.ldc_i4(-1);
                e.ret();
                e.mark(real);
                e.ldc_i4(42);
                e.ret();
            }),
        ),
    );
    assert_eq!(
        Run::method(&guarded)
            .statics(&mut StaticStore::new())
            .options(VmOptions::default())
            .explained()
            .ok(),
        Some(Value::I32(42))
    );
}

#[test]
fn a_type_initializer_past_the_call_depth_stops_the_run() {
    // Outer's initializer reads Inner.Value (and drops it), then sets
    // Outer.Value = 5. With room for one nested call only, Inner's
    // initializer can't run, so Outer's isn't known to have run as .NET
    // would run it.
    let mut module = Module::new("Lim", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let int_static = |ty: &Entry<TypeDef>| {
        ty.add_field(Field::new(
            FieldFlags::Public | FieldFlags::Static,
            "Value",
            FieldSig { ty: TypeSig::INT32 },
        ))
    };
    let inner = module.add_static_class("Lim", "Inner").unwrap();
    let inner_value = int_static(&inner);
    let set = inner_value.clone();
    inner.add_method(Method::new_cctor().with_body(Emitter::build(|e| {
        e.ldc_i4(1).stsfld(set).ret();
    })));
    let outer = module.add_static_class("Lim", "Outer").unwrap();
    let outer_value = int_static(&outer);
    let set = outer_value.clone();
    outer.add_method(Method::new_cctor().with_body(Emitter::build(|e| {
        e.ldsfld(inner_value).op(OpCode::Pop);
        e.ldc_i4(5).stsfld(set).ret();
    })));
    let app = module.add_static_class("Lim", "App").unwrap();
    let read = app.add_method(
        Method::public_static("Read", MethodSig::new_static(TypeSig::INT32, vec![])).with_body(
            Emitter::build(|e| {
                e.ldsfld(outer_value).ret();
            }),
        ),
    );
    let options = |call_depth| VmOptions {
        init_types: true,
        limits: VmLimits {
            call_depth,
            ..VmLimits::default()
        },
        ..VmOptions::default()
    };
    let deep = Run::method(&read)
        .statics(&mut StaticStore::new())
        .options(options(8))
        .explained();
    assert_eq!(deep.unwrap(), Value::I32(5));
    let shallow = Run::method(&read)
        .statics(&mut StaticStore::new())
        .options(options(1))
        .explained();
    assert!(
        matches!(shallow, Err(VmError::LimitExceeded(Limit::CallDepth))),
        "{shallow:?}"
    );
}
