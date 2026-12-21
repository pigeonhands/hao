#![cfg(all(feature = "coreclr", target_arch = "x86_64"))]

//! `CoreClrOptions::tiered_compilation`, judged by what happens to a method
//! that is called often enough to be recompiled. A process has one runtime, so
//! each setting runs in a child process.

use std::{
    sync::atomic::{AtomicI32, Ordering},
    time::Duration,
};

use hao::{
    dotnet::{
        entries::{well_known::SystemRuntimeInteropServicesType, Method},
        il::{Emitter, OpCode},
        md::streams::tables_stream::MethodImplFlags,
        module::{ModuleKind, TargetRuntime},
        signature::{MethodSig, TypeSig},
    },
    Module,
};
use hao_runtime::{jit, CoreClrOptions, Original, Runtime};

const ASSEMBLY: &str = "Tiering";
const TYPE: &str = "Tiering.Work";
const CHILD: &str = "HAO_TIERING_CHILD";
/// Calls per round, and rounds with a pause in between: the runtime counts
/// calls only once nothing new has been compiled for 100 ms, and recompiles on
/// a background thread.
const CALLS: i32 = 10_000;
const ROUNDS: i32 = 10;
const PAUSE: Duration = Duration::from_millis(120);

/// ```csharp
/// public static class Work {
///     [NoInlining] public static int Step(int x) => x / 7 * 7 + x % 7 + 1;
///     [UnmanagedCallersOnly] public static int Run(int calls) {
///         int x = 0;
///         while (x < calls) x = Step(x);
///         return x;
///     }
/// }
/// ```
fn fixture() -> Vec<u8> {
    let mut module = Module::new(
        ASSEMBLY,
        ModuleKind::Dll,
        TargetRuntime::NetCoreImplementation(9),
    );
    let uco = module
        .corlib_attribute(SystemRuntimeInteropServicesType::UnmanagedCallersOnlyAttribute)
        .unwrap();
    let ty = module.add_static_class(ASSEMBLY, "Work").unwrap();
    let int_to_int = || MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]);
    let mut step = Method::public_static("Step", int_to_int()).with_body(Emitter::build(|e| {
        e.ldarg(0).ldc_i4(7).op(OpCode::Div);
        e.ldc_i4(7).op(OpCode::Mul);
        e.ldarg(0).ldc_i4(7).op(OpCode::Rem).op(OpCode::Add);
        e.ldc_i4(1).op(OpCode::Add).ret();
    }));
    step.impl_flags |= MethodImplFlags::NoInlining;
    let step = ty.add_method(step);
    ty.add_method(
        Method::public_static("Run", int_to_int())
            .with_attribute(uco)
            .with_body(Emitter::build(|e| {
                let x = e.declare_local(TypeSig::INT32);
                let (top, end) = (e.label(), e.label());
                e.mark(top);
                e.ldloc(x).ldarg(0).branch(OpCode::Bge, end);
                e.ldloc(x).call(step).stloc(x);
                e.branch(OpCode::Br, top);
                e.mark(end);
                e.ldloc(x).ret();
            })),
    );
    module.write().unwrap()
}

/// Runs `test` alone in a child process; true in the child itself.
fn in_child(test: &str) -> bool {
    if std::env::var_os(CHILD).is_some() {
        return true;
    }
    if hao_runtime::find_dotnet_root().is_none() {
        eprintln!("skipping: .NET is not installed");
        return false;
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture"])
        .env(CHILD, "1")
        .env_remove("DOTNET_TieredCompilation")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{test} failed in its own process ({:?}):\n{}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    false
}

struct Fixture {
    runtime: Runtime,
    run: extern "C" fn(i32) -> i32,
}

impl Fixture {
    fn start(tiered_compilation: Option<bool>) -> Self {
        let runtime = Runtime::coreclr_with(&CoreClrOptions {
            tiered_compilation,
            ..Default::default()
        })
        .unwrap();
        runtime.load_assembly_bytes(ASSEMBLY, &fixture()).unwrap();
        let run = runtime.function_pointer(ASSEMBLY, TYPE, "Run").unwrap();
        Self {
            run: unsafe {
                std::mem::transmute::<*const std::ffi::c_void, extern "C" fn(i32) -> i32>(run)
            },
            runtime,
        }
    }

    /// Where `Step`'s code currently is.
    fn step_code(&self) -> usize {
        let entry = self.runtime.method_pointer(ASSEMBLY, TYPE, "Step").unwrap();
        unsafe { jit::resolve_jit_body(entry as usize) }
    }

    fn call_often(&self) {
        for _ in 0..ROUNDS {
            assert_eq!((self.run)(CALLS), CALLS);
            std::thread::sleep(PAUSE);
        }
    }

    /// How many of the calls ran a hook on `Step`.
    fn hooked_calls(&self) -> i32 {
        static HITS: AtomicI32 = AtomicI32::new(0);
        let _hook = self
            .runtime
            .hook_method(
                ASSEMBLY,
                TYPE,
                "Step",
                |x: i32, original: Original<_, i32>| {
                    HITS.fetch_add(1, Ordering::Relaxed);
                    original.call((x,))
                },
            )
            .unwrap();
        self.call_often();
        HITS.load(Ordering::Relaxed)
    }
}

#[test]
fn turned_off_a_methods_code_never_changes() {
    if in_child("turned_off_a_methods_code_never_changes") {
        let fixture = Fixture::start(Some(false));
        let before = fixture.step_code();
        fixture.call_often();
        assert_eq!(fixture.step_code(), before);
        assert_eq!(fixture.hooked_calls(), ROUNDS * CALLS);
    }
}

/// The other side: the test above would notice if the option did nothing.
#[test]
fn by_default_a_busy_method_is_recompiled() {
    if in_child("by_default_a_busy_method_is_recompiled") {
        let fixture = Fixture::start(None);
        let before = fixture.step_code();
        fixture.call_often();
        assert_ne!(fixture.step_code(), before);
    }
}
