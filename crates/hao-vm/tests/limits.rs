//! Execution limits and the configurable environment intrinsic.
//!
//! The interpreter must be safe to point at hostile/obfuscated input: a
//! non-terminating loop, runaway recursion, or a huge allocation each bail with
//! a typed [`VmError::LimitExceeded`] instead of hanging or exhausting memory.
//! And an environment-dependent value becomes a controlled constant when a host
//! supplies an [`EnvProvider`].

use hao::dotnet::il::{Emitter, Instruction, OpCode};
use hao::prelude::well_known::{EnvironmentMethod, SystemType, WellKnownMethod};
use hao::prelude::*;
use hao_vm::{
    run_method_explained_with, EnvProvider, Host, Limit, StaticStore, Value, VmError, VmLimits,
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

    let err = run_method_explained_with(
        &looper,
        &[],
        &mut StaticStore::new(),
        tight(VmLimits {
            steps: 10_000,
            ..VmLimits::default()
        }),
    )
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
    let err = run_method_explained_with(
        &big,
        &[],
        &mut StaticStore::new(),
        tight(VmLimits {
            array_len: 10,
            ..VmLimits::default()
        }),
    )
    .unwrap_err();
    assert!(
        matches!(err, VmError::LimitExceeded(Limit::ArrayLen)),
        "an over-cap newarr must hit the array-length limit, got {err:?}"
    );

    // With a generous cap the same method folds to the length.
    let ok = run_method_explained_with(
        &big,
        &[],
        &mut StaticStore::new(),
        tight(VmLimits::default()),
    );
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

    let err = run_method_explained_with(
        &rec,
        &[Value::I32(0)],
        &mut StaticStore::new(),
        tight(VmLimits {
            call_depth: 8,
            ..VmLimits::default()
        }),
    )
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
fn processor_count_folds_only_with_a_provider() {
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

    // No provider: the environment read is Unknown, so nothing folds.
    assert!(matches!(
        run_method_explained_with(&cpus, &[], &mut StaticStore::new(), VmOptions::default()),
        Err(VmError::Unresolved(_))
    ));

    // With a provider the predicate folds to the configured constant.
    let provider = Cpus(8);
    let opts = VmOptions {
        host: Host {
            env: Some(&provider),
            ..Host::default()
        },
        ..VmOptions::default()
    };
    assert_eq!(
        run_method_explained_with(&cpus, &[], &mut StaticStore::new(), opts).ok(),
        Some(Value::I32(8))
    );
}
