#![cfg(all(feature = "coreclr", target_arch = "x86_64"))]

//! GC-mode stress: managed code called back from Rust while another thread
//! forces collections. Two contexts reach Rust from managed code:
//!
//! - an inline hook on a JIT-compiled method, which runs in cooperative mode
//!   (no transition frame between the managed caller and the Rust callback);
//! - a native callback reached through an unmanaged `calli` (a P/Invoke-style
//!   transition), which runs in preemptive mode.
//!
//! In both, the callback calls an allocating managed method through a
//! [`Binding`], and the managed driver keeps a freshly allocated array live
//! across the call and checks it afterwards, so a collection that misses a
//! reference (or runs while managed code executes in preemptive mode) shows up
//! as a wrong value or a crash.

use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, OnceLock,
};

use hao::{
    dotnet::{
        entries::{
            well_known::{GcMethod, SystemRuntimeInteropServicesType, SystemType},
            Method,
        },
        il::{Emitter, MethodBody, OpCode},
        md::streams::tables_stream::MethodImplFlags,
        module::{ModuleKind, TargetRuntime},
        signature::{MethodSig, TypeSig},
    },
    Module,
};
use hao_runtime::{Binding, Original, Runtime};

const ASSEMBLY: &str = "GcStress";
const TYPE: &str = "GcStress.Ops";
/// Elements `Alloc` allocates and sums per call.
const ALLOC_LEN: i32 = 512;
/// `Alloc(ALLOC_LEN)`: the sum `0 + 1 + … + (ALLOC_LEN - 1)`.
const ALLOC_SUM: i32 = ALLOC_LEN * (ALLOC_LEN - 1) / 2;
/// Driver iterations per test.
const ITERATIONS: i32 = 100_000;

static ALLOC: Binding = unsafe { Binding::new(ASSEMBLY, TYPE, "Alloc", 1) };
// Separate binding (same method) resolved lazily inside a hook callback.
static ALLOC_LAZY: Binding = unsafe { Binding::new(ASSEMBLY, TYPE, "Alloc", 1) };

/// Emits `while (local < limit) { body; local++; }` with `local` starting at 0.
fn counted_loop(
    e: &mut Emitter,
    local: u16,
    limit: impl Fn(&mut Emitter),
    body: impl Fn(&mut Emitter),
) {
    e.ldc_i4(0).stloc(local);
    let (top, end) = (e.label(), e.label());
    e.mark(top);
    e.ldloc(local);
    limit(e);
    e.branch(OpCode::Bge, end);
    body(e);
    e.ldloc(local).ldc_i4(1).op(OpCode::Add).stloc(local);
    e.branch(OpCode::Br, top);
    e.mark(end);
}

/// The driver loop shared by the hooked and native drivers:
///
/// ```csharp
/// int failures = 0;
/// for (int i = 0; i < iterations; i++) {
///     int[] keep = new int[16];
///     for (int j = 0; j < 16; j++) keep[j] = i + j;
///     if (<call>(i) != i + 1) failures++;
///     for (int j = 0; j < 16; j++) if (keep[j] != i + j) failures++;
/// }
/// return failures;
/// ```
///
/// `call_target` pushes the call's result with `i` in local 1.
fn driver_body(
    int32: hao::dotnet::entries::TypeDefOrRef,
    call_target: impl Fn(&mut Emitter),
) -> MethodBody {
    Emitter::build(|e| {
        let failures = e.declare_local(TypeSig::INT32);
        let i = e.declare_local(TypeSig::INT32);
        let keep = e.declare_local(TypeSig::SzArray(Box::new(TypeSig::INT32)));
        let j = e.declare_local(TypeSig::INT32);
        let count_failure = |e: &mut Emitter| {
            e.ldloc(failures).ldc_i4(1).op(OpCode::Add).stloc(failures);
        };
        counted_loop(
            e,
            i,
            |e| {
                e.ldarg(0);
            },
            |e| {
                e.ldc_i4(16).newarr(int32.clone()).stloc(keep);
                counted_loop(
                    e,
                    j,
                    |e| {
                        e.ldc_i4(16);
                    },
                    |e| {
                        e.ldloc(keep).ldloc(j).ldloc(i).ldloc(j).op(OpCode::Add);
                        e.op(OpCode::Stelem_I4);
                    },
                );
                call_target(e);
                e.ldloc(i).ldc_i4(1).op(OpCode::Add);
                let ok = e.label();
                e.branch(OpCode::Beq, ok);
                count_failure(e);
                e.mark(ok);
                counted_loop(
                    e,
                    j,
                    |e| {
                        e.ldc_i4(16);
                    },
                    |e| {
                        e.ldloc(keep).ldloc(j).op(OpCode::Ldelem_I4);
                        e.ldloc(i).ldloc(j).op(OpCode::Add);
                        let same = e.label();
                        e.branch(OpCode::Beq, same);
                        count_failure(e);
                        e.mark(same);
                    },
                );
            },
        );
        e.ldloc(failures).ret();
    })
}

/// ```csharp
/// public static class GcStress.Ops {
///     public static int Alloc(int n) { var a = new int[n]; …fill a[k] = k…; return sum(a); }
///     [NoInlining] public static int Target(int x) => x + 1;      // hooked
///     [NoInlining] public static int Target2(int x) => x + 1;     // hooked (lazy-resolve probe)
///     [UnmanagedCallersOnly] public static void Collect(int count) { while (count-- > 0) GC.Collect(); }
///     [UnmanagedCallersOnly] public static int DriveHooked(int iterations);   // calls Target
///     [UnmanagedCallersOnly] public static int DriveHooked2(int iterations);  // calls Target2
///     [UnmanagedCallersOnly] public static int DriveNative(int iterations, nint callback);
/// }
/// ```
fn stress_assembly() -> Vec<u8> {
    let mut module = Module::new(
        ASSEMBLY,
        ModuleKind::Dll,
        TargetRuntime::NetCoreImplementation(9),
    );
    let int32 = module.corlib_type(SystemType::Int32).unwrap();
    let collect = module.import_well_known_method(GcMethod::Collect).unwrap();
    let uco = module
        .corlib_attribute(SystemRuntimeInteropServicesType::UnmanagedCallersOnlyAttribute)
        .unwrap();
    let ty = module.add_static_class(ASSEMBLY, "Ops").unwrap();

    let int_to_int = || MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]);
    ty.add_method(
        Method::public_static("Alloc", int_to_int()).with_body(Emitter::build(|e| {
            let array = e.declare_local(TypeSig::SzArray(Box::new(TypeSig::INT32)));
            let k = e.declare_local(TypeSig::INT32);
            let sum = e.declare_local(TypeSig::INT32);
            e.ldarg(0).newarr(int32.clone()).stloc(array);
            let limit = |e: &mut Emitter| {
                e.ldarg(0);
            };
            counted_loop(e, k, limit, |e| {
                e.ldloc(array).ldloc(k).ldloc(k).op(OpCode::Stelem_I4);
            });
            counted_loop(e, k, limit, |e| {
                e.ldloc(sum).ldloc(array).ldloc(k).op(OpCode::Ldelem_I4);
                e.op(OpCode::Add).stloc(sum);
            });
            e.ldloc(sum).ret();
        })),
    );

    let mut targets = Vec::new();
    for name in ["Target", "Target2"] {
        let mut target = Method::public_static(name, int_to_int()).with_body(Emitter::build(|e| {
            e.ldarg(0).ldc_i4(1).op(OpCode::Add).ret();
        }));
        target.impl_flags |= MethodImplFlags::NoInlining;
        targets.push(ty.add_method(target));
    }

    ty.add_method(
        Method::public_static(
            "Collect",
            MethodSig::new_static(TypeSig::VOID, vec![TypeSig::INT32]),
        )
        .with_attribute(uco.clone())
        .with_body(Emitter::build(|e| {
            let k = e.declare_local(TypeSig::INT32);
            counted_loop(
                e,
                k,
                |e| {
                    e.ldarg(0);
                },
                |e| {
                    e.call(collect.clone());
                },
            );
            e.ret();
        })),
    );

    for (name, target) in ["DriveHooked", "DriveHooked2"].into_iter().zip(&targets) {
        ty.add_method(
            Method::public_static(name, int_to_int())
                .with_attribute(uco.clone())
                .with_body(driver_body(int32.clone(), |e| {
                    e.ldloc(1).call(target.clone());
                })),
        );
    }

    ty.add_method(
        Method::public_static(
            "DriveNative",
            MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32, TypeSig::NATIVE_INT]),
        )
        .with_attribute(uco)
        .with_body(driver_body(int32.clone(), |e| {
            // An unmanaged cdecl `calli` transitions to preemptive mode, as a
            // P/Invoke does.
            e.ldloc(1).ldarg(1);
            e.calli(MethodSig::native(TypeSig::INT32, vec![TypeSig::INT32]));
        })),
    );

    module.write().unwrap()
}

/// The runtime with the stress assembly loaded, or `None` without .NET.
fn stress_runtime() -> Option<&'static Runtime> {
    static RUNTIME: OnceLock<Option<Runtime>> = OnceLock::new();
    RUNTIME
        .get_or_init(|| {
            hao_runtime::find_dotnet_root()?;
            let runtime = Runtime::coreclr().unwrap();
            runtime
                .load_assembly_bytes(ASSEMBLY, &stress_assembly())
                .unwrap();
            Some(runtime)
        })
        .as_ref()
}

fn uco<F: Copy>(runtime: &Runtime, method: &str) -> F {
    let pointer = runtime.function_pointer(ASSEMBLY, TYPE, method).unwrap();
    assert_eq!(std::mem::size_of::<F>(), std::mem::size_of::<usize>());
    unsafe { std::mem::transmute_copy(&pointer) }
}

/// Runs `GC.Collect()` in a loop on a background thread until the returned
/// flag is set.
fn start_collector(runtime: &Runtime) -> (Arc<AtomicBool>, std::thread::JoinHandle<()>) {
    let collect: extern "C" fn(i32) = uco(runtime, "Collect");
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    let thread = std::thread::spawn(move || {
        while !flag.load(Ordering::Relaxed) {
            collect(4);
        }
    });
    (stop, thread)
}

/// `Alloc(ALLOC_LEN)` through the binding, as its offset from the expected sum
/// (0 when it ran correctly).
fn alloc_error(binding: &Binding, runtime: &Runtime) -> hao_runtime::Result<i32> {
    let sum = binding.call1(runtime, ALLOC_LEN as u64)? as i32;
    Ok(sum.wrapping_sub(ALLOC_SUM))
}

/// Known to fail: the Rust trampoline between the managed caller and the
/// callback is a native frame without a transition frame, so when the callback
/// reaches a GC safepoint (here by allocating) the stack walk stops at it and
/// the caller's live references are not updated. Fixing it needs the hook's
/// entry to be a managed stub that calls the callback through a P/Invoke.
#[test]
#[ignore = "inline-hook callbacks that reach a GC safepoint hide the caller's frames from the GC"]
fn hook_callback_calls_allocating_method_under_gc_pressure() {
    let Some(runtime) = stress_runtime() else {
        eprintln!("skipping: .NET is not installed");
        return;
    };
    runtime.resolve_all(&[&ALLOC]).unwrap();

    let hook = runtime
        .hook_method(
            ASSEMBLY,
            TYPE,
            "Target",
            |x: i32, original: Original<_, i32>| -> i32 {
                let runtime = stress_runtime().unwrap();
                let error = alloc_error(&ALLOC, runtime).unwrap_or(i32::MIN);
                original.call((x,)).wrapping_add(error)
            },
        )
        .unwrap();
    let drive: extern "C" fn(i32) -> i32 = uco(runtime, "DriveHooked");

    let (stop, collector) = start_collector(runtime);
    let failures = drive(ITERATIONS);
    stop.store(true, Ordering::Relaxed);
    collector.join().unwrap();
    hook.remove().unwrap();
    assert_eq!(failures, 0, "failed checks in the hooked driver");
}

extern "C" fn native_tick(x: i32) -> i32 {
    let runtime = stress_runtime().unwrap();
    let error = alloc_error(&ALLOC, runtime).unwrap_or(i32::MIN);
    x.wrapping_add(1).wrapping_add(error)
}

#[test]
fn pinvoke_tick_calls_allocating_method_under_gc_pressure() {
    let Some(runtime) = stress_runtime() else {
        eprintln!("skipping: .NET is not installed");
        return;
    };
    runtime.resolve_all(&[&ALLOC]).unwrap();
    let drive: extern "C" fn(i32, usize) -> i32 = uco(runtime, "DriveNative");

    let (stop, collector) = start_collector(runtime);
    let failures = drive(ITERATIONS, native_tick as *const () as usize);
    stop.store(true, Ordering::Relaxed);
    collector.join().unwrap();
    assert_eq!(failures, 0, "failed checks in the native-callback driver");
}

/// Set in the child process of [`lazy_resolve_inside_a_hook_does_not_abort`].
const LAZY_CHILD: &str = "HAO_GC_MODE_LAZY_CHILD";

/// A binding resolved for the first time inside a hook callback (cooperative
/// mode) must not take the process down: resolving goes through the loader's
/// `[UnmanagedCallersOnly]` helpers, which can't be entered from managed code.
/// Runs in a child process so an abort is observed rather than suffered.
#[test]
fn lazy_resolve_inside_a_hook_does_not_abort() {
    let Some(runtime) = stress_runtime() else {
        eprintln!("skipping: .NET is not installed");
        return;
    };
    if std::env::var_os(LAZY_CHILD).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "lazy_resolve_inside_a_hook_does_not_abort",
                "--nocapture",
            ])
            .env(LAZY_CHILD, "1")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "child failed ({:?}):\n{stdout}\n{stderr}",
            output.status
        );
        assert!(stdout.contains("lazy resolve outcome: error"), "{stdout}");
        return;
    }

    let outcome = Arc::new(std::sync::Mutex::new(None::<String>));
    let seen = outcome.clone();
    let hook = runtime
        .hook_method(
            ASSEMBLY,
            TYPE,
            "Target2",
            move |x: i32, original: Original<_, i32>| -> i32 {
                let runtime = stress_runtime().unwrap();
                let mut seen = seen.lock().unwrap();
                if seen.is_none() {
                    *seen = Some(match ALLOC_LAZY.resolve(runtime) {
                        Ok(address) => format!("resolved at {address:#x}"),
                        Err(error) => format!("error: {error}"),
                    });
                }
                original.call((x,))
            },
        )
        .unwrap();
    let drive: extern "C" fn(i32) -> i32 = uco(runtime, "DriveHooked2");
    assert_eq!(drive(1), 0);
    hook.remove().unwrap();
    let outcome = outcome.lock().unwrap();
    println!(
        "lazy resolve outcome: {}",
        outcome.as_deref().unwrap_or("the hook did not run")
    );
}
