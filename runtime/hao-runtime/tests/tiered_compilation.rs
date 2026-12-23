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
        il::{Emitter, MethodBody, OpCode},
        md::streams::tables_stream::MethodImplFlags,
        module::{ModuleKind, TargetRuntime},
        signature::{MethodSig, TypeSig},
    },
    Module,
};
use hao_runtime::{jit, CoreClrOptions, MethodHook, Original, Runtime};

const ASSEMBLY: &str = "Tiering";
const TYPE: &str = "Tiering.Work";
const CHILD: &str = "HAO_TIERING_CHILD";
/// Calls per round, and rounds with a pause in between: the runtime counts
/// calls only once nothing new has been compiled for 100 ms, and recompiles on
/// a background thread.
const CALLS: i32 = 10_000;
const ROUNDS: i32 = 10;
/// Where `Count` stops.
const COUNT_TO: i32 = 200_000;
const PAUSE: Duration = Duration::from_millis(120);

/// ```csharp
/// public static class Work {
///     [NoInlining] public static int Step(int x) => x / 7 * 7 + x % 7 + 1;
///     // Long enough to be replaced while it runs (on-stack replacement).
///     [NoInlining] public static int Count(int x) { while (x < 200_000) x = x / 7 * 7 + x % 7 + 1; return x; }
///     [UnmanagedCallersOnly] public static int Run(int calls) {
///         int x = 0;
///         while (x < calls) x = Step(x);
///         return x;
///     }
///     [UnmanagedCallersOnly] public static int RunCount(int x) => Count(x);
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
    let increment = |e: &mut Emitter| {
        e.ldarg(0).ldc_i4(7).op(OpCode::Div);
        e.ldc_i4(7).op(OpCode::Mul);
        e.ldarg(0).ldc_i4(7).op(OpCode::Rem).op(OpCode::Add);
        e.ldc_i4(1).op(OpCode::Add);
    };
    let target = |name: &str, body: MethodBody| {
        let mut method = Method::public_static(name, int_to_int()).with_body(body);
        method.impl_flags |= MethodImplFlags::NoInlining;
        ty.add_method(method)
    };
    let step = target(
        "Step",
        Emitter::build(|e| {
            increment(e);
            e.ret();
        }),
    );
    let count = target(
        "Count",
        Emitter::build(|e| {
            let (top, end) = (e.label(), e.label());
            e.mark(top);
            e.ldarg(0).ldc_i4(COUNT_TO).branch(OpCode::Bge, end);
            increment(e);
            e.starg(0).branch(OpCode::Br, top);
            e.mark(end);
            e.ldarg(0).ret();
        }),
    );
    ty.add_method(
        Method::public_static("RunCount", int_to_int())
            .with_attribute(uco.clone())
            .with_body(Emitter::build(|e| {
                e.ldarg(0).call(count).ret();
            })),
    );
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

/// Hooked calls in this process.
static HITS: AtomicI32 = AtomicI32::new(0);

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
        unsafe { jit::resolve_jit_body(entry as usize) }.unwrap()
    }

    fn call_often(&self) {
        for _ in 0..ROUNDS {
            assert_eq!((self.run)(CALLS), CALLS);
            std::thread::sleep(PAUSE);
        }
    }

    /// How many of the calls ran a hook on `Step`.
    fn hooked_calls(&self) -> i32 {
        let hook = self.hook("Step");
        self.call_often();
        hook.remove().unwrap();
        HITS.load(Ordering::Relaxed)
    }

    /// Hooks a method to add to `HITS`.
    fn hook(&self, method: &str) -> MethodHook {
        self.runtime
            .hook_method(
                ASSEMBLY,
                TYPE,
                method,
                |x: i32, original: Original<_, i32>| {
                    HITS.fetch_add(1, Ordering::Relaxed);
                    original.call((x,))
                },
            )
            .unwrap()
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

/// The hooked method would be recompiled as in the test above, and is once the
/// hook is gone and something else asks for it.
#[test]
fn a_hook_survives_the_method_being_called_often() {
    if in_child("a_hook_survives_the_method_being_called_often") {
        let fixture = Fixture::start(None);
        assert_eq!(fixture.hooked_calls(), ROUNDS * CALLS);
        assert_eq!((fixture.run)(CALLS), CALLS);
        assert_eq!(HITS.load(Ordering::Relaxed), ROUNDS * CALLS, "removed");
    }
}

/// Hooked right when its recompilation is due.
#[test]
fn a_hook_applied_to_a_busy_method_stays() {
    if in_child("a_hook_applied_to_a_busy_method_stays") {
        let fixture = Fixture::start(None);
        // Loads what the first hook needs, and starts watching the JIT.
        fixture.hook("Count").remove().unwrap();
        assert_eq!((fixture.run)(CALLS), CALLS);
        std::thread::sleep(Duration::from_millis(100));
        for _ in 0..3 {
            assert_eq!((fixture.run)(CALLS), CALLS);
        }
        assert_eq!(fixture.hooked_calls(), ROUNDS * CALLS);
    }
}

/// The runtime also replaces a method in the middle of a long loop. That
/// compilation has to go through, and must not detach the hook.
#[test]
fn a_hooked_method_with_a_long_loop_still_runs() {
    if in_child("a_hooked_method_with_a_long_loop_still_runs") {
        let fixture = Fixture::start(None);
        let run: extern "C" fn(i32) -> i32 = unsafe {
            std::mem::transmute(
                fixture
                    .runtime
                    .function_pointer(ASSEMBLY, TYPE, "RunCount")
                    .unwrap(),
            )
        };
        let _hook = fixture.hook("Count");
        for _ in 0..5 {
            for _ in 0..40 {
                assert_eq!(run(0), COUNT_TO);
            }
            std::thread::sleep(PAUSE);
        }
        assert_eq!(HITS.load(Ordering::Relaxed), 200);
    }
}

/// A framework method comes precompiled, and is recompiled just the same.
#[test]
fn a_hook_on_a_precompiled_framework_method_stays() {
    if in_child("a_hook_on_a_precompiled_framework_method_stays") {
        let runtime = Runtime::coreclr().unwrap();
        let (assembly, ty, method) = ("System.Private.CoreLib", "System.DateTime", "DaysInMonth");
        let entry = runtime.method_pointer(assembly, ty, method).unwrap() as usize;
        let february = || unsafe { runtime.invoke(entry, &[2024, 2]) }.unwrap() as i32;
        assert_eq!(february(), 29);
        let hook = runtime
            .hook_method(
                assembly,
                ty,
                method,
                |year: i32, month: i32, original: Original<_, i32>| {
                    HITS.fetch_add(1, Ordering::Relaxed);
                    original.call((year, month)) + 1
                },
            )
            .unwrap();
        for _ in 0..ROUNDS {
            for _ in 0..200 {
                assert_eq!(february(), 30);
            }
            std::thread::sleep(PAUSE);
        }
        assert_eq!(HITS.load(Ordering::Relaxed), ROUNDS * 200);
        hook.remove().unwrap();
        assert_eq!(february(), 29);
    }
}

/// Counts the calls that reach `code`, which goes on as it was.
fn count_calls_at(code: usize) -> hooking::SavedRegisterHook<'static> {
    let target = std::ptr::NonNull::new(code as *mut std::ffi::c_void).unwrap();
    // SAFETY: `code` is the start of a method's code, which no thread runs.
    unsafe {
        let mut hook = hooking::HookBuilder::at(target)
            .detour_save_registers_fn(|_| {
                HITS.fetch_add(1, Ordering::Relaxed);
                hooking::DispatchResult::Passthrough
            })
            .unwrap();
        hook.apply_hook().unwrap();
        hook
    }
}

#[test]
fn a_hook_at_an_address_is_left_behind_by_a_recompilation() {
    if in_child("a_hook_at_an_address_is_left_behind_by_a_recompilation") {
        let fixture = Fixture::start(None);
        let code = fixture.step_code();
        let _hook = count_calls_at(code);
        fixture.call_often();
        assert_ne!(fixture.step_code(), code);
        assert!(HITS.load(Ordering::Relaxed) < ROUNDS * CALLS);
    }
}

#[test]
fn a_hook_at_an_address_stays_while_the_code_is_kept() {
    if in_child("a_hook_at_an_address_stays_while_the_code_is_kept") {
        let fixture = Fixture::start(None);
        let kept = fixture
            .runtime
            .keep_compiled_code(fixture.step_code())
            .unwrap();
        let code = fixture.step_code();
        let hook = count_calls_at(code);
        // Kept twice, and once is enough.
        let again = fixture.runtime.keep_compiled_code(code).unwrap();
        drop(kept);
        fixture.call_often();
        assert_eq!(HITS.load(Ordering::Relaxed), ROUNDS * CALLS);
        assert_eq!(fixture.step_code(), code);
        drop((again, hook));
    }
}

#[test]
fn a_replaced_method_is_still_told_by_its_first_code() {
    if in_child("a_replaced_method_is_still_told_by_its_first_code") {
        let fixture = Fixture::start(None);
        let first = fixture.step_code();
        fixture.call_often();
        assert_ne!(fixture.step_code(), first);
        assert!(fixture.runtime.keep_compiled_code(first).is_ok());
    }
}

#[test]
fn precompiled_code_is_kept_and_what_is_no_method_is_refused() {
    if in_child("precompiled_code_is_kept_and_what_is_no_method_is_refused") {
        let runtime = Runtime::coreclr().unwrap();
        let (assembly, ty, method) = ("System.Private.CoreLib", "System.DateTime", "DaysInMonth");
        let entry = runtime.method_pointer(assembly, ty, method).unwrap() as usize;
        // SAFETY: `int DaysInMonth(int, int)` is static.
        let february = || unsafe { runtime.invoke(entry, &[2024, 2]) }.unwrap() as i32;
        assert_eq!(february(), 29);
        // SAFETY: a method's entry point.
        let code = unsafe { jit::resolve_jit_body(entry) }.unwrap();
        // SAFETY: the reads are checked.
        assert!(!unsafe { jit::is_jit_compiled_code(code) }, "precompiled");
        let _kept = runtime.keep_compiled_code(code).unwrap();
        let _hook = count_calls_at(code);
        for _ in 0..ROUNDS {
            for _ in 0..200 {
                assert_eq!(february(), 29);
            }
            std::thread::sleep(PAUSE);
        }
        assert_eq!(HITS.load(Ordering::Relaxed), ROUNDS * 200);

        // The stub in front of the method, native code, and nothing at all.
        for wrong in [entry, count_calls_at as *const () as usize, 0, 0x10] {
            let refused = runtime.keep_compiled_code(wrong).unwrap_err();
            assert!(
                matches!(refused, hao_runtime::Error::NotFound(_)),
                "{refused:?}"
            );
        }
    }
}
