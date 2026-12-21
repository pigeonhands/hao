#![cfg(all(feature = "coreclr", target_arch = "x86_64"))]

//! GC-mode stress: managed code called back from Rust while another thread
//! forces collections. Rust is reached from managed code in two ways, both of
//! which leave the thread in preemptive mode with the managed caller's frames
//! walkable:
//!
//! - a `hook_method` callback, through the hook's managed stub;
//! - a native callback reached through an unmanaged `calli` (a P/Invoke).
//!
//! In both, the callback calls an allocating managed method through a
//! [`Binding`], and the managed driver keeps a freshly allocated array live
//! across the call and checks it afterwards, so a collection that misses a
//! reference (or runs while managed code executes in preemptive mode) shows up
//! as a wrong value or a crash.
//!
//! The hooked tests run in a child process each, with tiered compilation off (so
//! the hooked code is optimized) or on.

use std::sync::{
    atomic::{AtomicBool, AtomicI32, Ordering},
    Arc, OnceLock,
};

use hao::{
    dotnet::{
        entries::{
            well_known::{GcMethod, ObjectMethod, SystemRuntimeInteropServicesType, SystemType},
            Method, TypeDef,
        },
        il::{Emitter, MemberToken, MethodBody, OpCode},
        md::streams::tables_stream::{MethodFlags, MethodImplFlags, TypeAttributes},
        module::{ModuleKind, TargetRuntime},
        signature::{MethodSig, TypeSig},
    },
    Module,
};
use hao_runtime::{Binding, ClrObject, HookCallback, Original, Runtime};

const ASSEMBLY: &str = "GcStress";
const TYPE: &str = "GcStress.Ops";
/// Elements `Alloc` allocates and sums per call.
const ALLOC_LEN: i32 = 512;
/// `Alloc(ALLOC_LEN)`: the sum `0 + 1 + … + (ALLOC_LEN - 1)`.
const ALLOC_SUM: i32 = ALLOC_LEN * (ALLOC_LEN - 1) / 2;
/// Driver iterations of the native callback test.
const ITERATIONS: i32 = 10_000;
/// Driver iterations when every call runs a hook that waits for collections.
const HOOKED_ITERATIONS: i32 = 3_000;

/// Adds 1 to the integer on the stack and returns it. Written so that the
/// optimized code is still long enough to patch.
fn long_increment(e: &mut Emitter) {
    let x = e.declare_local(TypeSig::INT32);
    // x == (x / 7) * 7 + x % 7
    e.stloc(x)
        .ldloc(x)
        .ldc_i4(7)
        .op(OpCode::Div)
        .ldc_i4(7)
        .op(OpCode::Mul);
    e.ldloc(x).ldc_i4(7).op(OpCode::Rem).op(OpCode::Add);
    e.ldc_i4(1).op(OpCode::Add).ret();
}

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

/// Adds `GcStress.Virtual`; returns its constructor and its `Next` method.
fn virtual_type(module: &mut Module) -> (MemberToken, MemberToken) {
    let object = module.corlib_type(SystemType::Object).unwrap();
    let object_ctor = module.import_well_known_method(ObjectMethod::Ctor).unwrap();
    let ty = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        ASSEMBLY,
        "Virtual",
        Some(object),
    ));
    let instance = |name: &str, ret: TypeSig, params: Vec<TypeSig>, body: MethodBody| {
        let mut method = Method::public_static(name, MethodSig::new_instance(ret, params));
        method.flags.remove(MethodFlags::Static);
        method.body = Some(body);
        method
    };
    let mut ctor = instance(
        ".ctor",
        TypeSig::VOID,
        vec![],
        Emitter::build(|e| {
            e.ldarg(0).call(object_ctor).ret();
        }),
    );
    ctor.flags |= MethodFlags::SpecialName | MethodFlags::RTSpecialName;
    let mut next = instance(
        "Next",
        TypeSig::INT32,
        vec![TypeSig::INT32],
        Emitter::build(|e| {
            e.ldarg(1);
            long_increment(e);
        }),
    );
    next.flags |= MethodFlags::Virtual | MethodFlags::NewSlot;
    next.impl_flags |= MethodImplFlags::NoInlining;
    (
        MemberToken::Method(ty.add_method(ctor)),
        MemberToken::Method(ty.add_method(next)),
    )
}

/// ```csharp
/// public static class GcStress.Ops {
///     public static int Alloc(int n) { var a = new int[n]; …fill a[k] = k…; return sum(a); }
///     [NoInlining] public static int Target(int x) => x + 1;      // hooked
///     [NoInlining] public static int Target2(int x) => x + 1;     // hooked (lazy-resolve probe)
///     [NoInlining] public static int First(int[] a) => a[0] + 1;  // hooked
///     [NoInlining] public static int[] Create(int x) => new int[4] { 0, 0, 0, x + 1 }; // hooked
///     [UnmanagedCallersOnly] public static void Collect(int count) { while (count-- > 0) GC.Collect(); }
///     [UnmanagedCallersOnly] public static int DriveHooked(int iterations);   // calls Target
///     [UnmanagedCallersOnly] public static int DriveHooked2(int iterations);  // calls Target2
///     [UnmanagedCallersOnly] public static int DriveNative(int iterations, nint callback);
///     // …and DriveFirst, DriveCreate, DriveVirtual
/// }
/// public class GcStress.Virtual { [NoInlining] public virtual int Next(int x) => x + 1; }  // hooked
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
            e.ldarg(0);
            long_increment(e);
        }));
        target.impl_flags |= MethodImplFlags::NoInlining;
        targets.push(ty.add_method(target));
    }

    let (virtual_ctor, virtual_target) = virtual_type(&mut module);
    let int_array = || TypeSig::SzArray(Box::new(TypeSig::INT32));

    let mut first = Method::public_static(
        "First",
        MethodSig::new_static(TypeSig::INT32, vec![int_array()]),
    )
    .with_body(Emitter::build(|e| {
        e.ldarg(0).ldc_i4(0).op(OpCode::Ldelem_I4);
        long_increment(e);
    }));
    first.impl_flags |= MethodImplFlags::NoInlining;
    let first = ty.add_method(first);

    let mut create = Method::public_static(
        "Create",
        MethodSig::new_static(int_array(), vec![TypeSig::INT32]),
    )
    .with_body(Emitter::build(|e| {
        let array = e.declare_local(int_array());
        e.ldc_i4(4).newarr(int32.clone()).stloc(array);
        e.ldloc(array).ldc_i4(3);
        e.ldarg(0).ldc_i4(1).op(OpCode::Add);
        e.op(OpCode::Stelem_I4).ldloc(array).ret();
    }));
    create.impl_flags |= MethodImplFlags::NoInlining;
    let create = ty.add_method(create);

    let add_driver = |name: &str, call_target: &dyn Fn(&mut Emitter)| {
        ty.add_method(
            Method::public_static(name, int_to_int())
                .with_attribute(uco.clone())
                .with_body(driver_body(int32.clone(), call_target)),
        );
    };
    add_driver("DriveFirst", &|e| {
        // The array the driver keeps: its first element is `i`.
        e.ldloc(2).call(first.clone());
    });
    add_driver("DriveCreate", &|e| {
        e.ldloc(1).call(create.clone());
        e.ldc_i4(3).op(OpCode::Ldelem_I4);
    });
    add_driver("DriveVirtual", &|e| {
        e.newobj(virtual_ctor.clone());
        e.ldloc(1).callvirt(virtual_target.clone());
    });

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

/// Runs the calling test alone in a child process with `environment` and
/// asserts that it passes there, so that a crash is observed rather than
/// suffered. Returns `None` in the parent, which is then done, and whatever
/// `body` returns in the child. `None` too without .NET.
fn in_child<T>(test: &str, environment: &[(&str, &str)], body: impl FnOnce() -> T) -> Option<T> {
    const IN_CHILD: &str = "HAO_GC_MODE_CHILD";
    if hao_runtime::find_dotnet_root().is_none() {
        eprintln!("skipping: .NET is not installed");
        return None;
    }
    if std::env::var_os(IN_CHILD).is_some() {
        return Some(body());
    }
    // One at a time: each keeps every GC thread busy.
    static RUNNING: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _running = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture"])
        .env(IN_CHILD, "1")
        .envs(environment.iter().copied())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{test} failed in its own process ({:?}):\n{}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    None
}

/// Hooks optimized code, which keeps more references in registers.
const OPTIMIZED: &[(&str, &str)] = &[("DOTNET_TieredCompilation", "0")];
/// Hooks unoptimized code that would be recompiled during the test.
const TIERED: &[(&str, &str)] = &[("DOTNET_TieredCompilation", "1")];

/// How many times the callback under test ran.
static HITS: AtomicI32 = AtomicI32::new(0);

/// Allocates through the binding, as a hook callback may; 0 when it worked.
fn hit() -> i32 {
    HITS.fetch_add(1, Ordering::Relaxed);
    alloc_error(&ALLOC, stress_runtime().unwrap()).unwrap_or(i32::MIN)
}

/// Hooks `type_name::method`, runs `driver` against a collecting thread, and
/// checks that no reference went stale and that every call was hooked. For a
/// child process.
fn stress_hook<Args, R, F>(type_name: &str, method: &str, driver: &str, callback: F)
where
    Args: hao_runtime::CallArgs,
    R: hao_runtime::ClrAbi,
    F: HookCallback<Args, R>,
{
    let runtime = stress_runtime().unwrap();
    runtime.resolve_all(&[&ALLOC]).unwrap();
    let hook = runtime
        .hook_method(ASSEMBLY, type_name, method, callback)
        .unwrap();
    let drive: extern "C" fn(i32) -> i32 = uco(runtime, driver);

    let (stop, collector) = start_collector(runtime);
    let failures = drive(HOOKED_ITERATIONS);
    stop.store(true, Ordering::Relaxed);
    collector.join().unwrap();
    hook.remove().unwrap();
    assert_eq!(failures, 0, "failed checks in the hooked driver");
    assert_eq!(HITS.load(Ordering::Relaxed), HOOKED_ITERATIONS, "callbacks");
}

#[test]
fn hook_callback_calls_allocating_method_under_gc_pressure() {
    let test = "hook_callback_calls_allocating_method_under_gc_pressure";
    in_child(test, OPTIMIZED, || {
        stress_hook(
            TYPE,
            "Target",
            "DriveHooked",
            |x: i32, original: Original<_, i32>| original.call((x,)).wrapping_add(hit()),
        );
    });
}

/// The array is also held (and moved, if it weren't pinned) by the driver.
#[test]
fn an_object_argument_stays_put_while_the_callback_allocates() {
    let test = "an_object_argument_stays_put_while_the_callback_allocates";
    in_child(test, OPTIMIZED, || {
        stress_hook(
            TYPE,
            "First",
            "DriveFirst",
            // Declared as a plain address: the method's signature says it is an
            // object, and that is what decides.
            |array: usize, original: Original<_, i32>| {
                let error = hit();
                original.call((array,)).wrapping_add(error)
            },
        );
    });
}

/// Nothing but the hook holds the array between the original returning it and
/// the driver receiving it.
#[test]
fn a_returned_object_stays_alive_while_the_callback_allocates() {
    let test = "a_returned_object_stays_alive_while_the_callback_allocates";
    in_child(test, OPTIMIZED, || {
        stress_hook(
            TYPE,
            "Create",
            "DriveCreate",
            |x: i32, original: Original<_, ClrObject>| {
                let array = original.call((x,));
                if hit() == 0 {
                    array
                } else {
                    ClrObject::NULL
                }
            },
        );
    });
}

/// Hooked before its first call, when the entry point still leads nowhere.
#[test]
fn a_virtual_method_is_hooked_before_its_first_call() {
    let test = "a_virtual_method_is_hooked_before_its_first_call";
    in_child(test, TIERED, || {
        stress_hook(
            "GcStress.Virtual",
            "Next",
            "DriveVirtual",
            |this: ClrObject, x: i32, original: Original<_, i32>| {
                let error = hit();
                original.call((this, x)).wrapping_add(error)
            },
        );
    });
}

extern "C" fn native_tick(x: i32) -> i32 {
    let runtime = stress_runtime().unwrap();
    let error = alloc_error(&ALLOC, runtime).unwrap_or(i32::MIN);
    x.wrapping_add(1).wrapping_add(error)
}

#[test]
fn pinvoke_tick_calls_allocating_method_under_gc_pressure() {
    let test = "pinvoke_tick_calls_allocating_method_under_gc_pressure";
    in_child(test, &[], || {
        let runtime = stress_runtime().unwrap();
        runtime.resolve_all(&[&ALLOC]).unwrap();
        let drive: extern "C" fn(i32, usize) -> i32 = uco(runtime, "DriveNative");

        let (stop, collector) = start_collector(runtime);
        let failures = drive(ITERATIONS, native_tick as *const () as usize);
        stop.store(true, Ordering::Relaxed);
        collector.join().unwrap();
        assert_eq!(failures, 0, "failed checks in the native-callback driver");
    });
}

/// Resolving a binding goes through the loader's `[UnmanagedCallersOnly]`
/// helpers, which abort the process when entered from a thread that is already
/// in managed code. A callback's thread isn't.
#[test]
fn a_binding_can_be_resolved_inside_a_hook() {
    in_child("a_binding_can_be_resolved_inside_a_hook", &[], || {
        let runtime = stress_runtime().unwrap();
        let outcome = Arc::new(OnceLock::new());
        let seen = outcome.clone();
        let hook = runtime
            .hook_method(
                ASSEMBLY,
                TYPE,
                "Target2",
                move |x: i32, original: Original<_, i32>| {
                    let runtime = stress_runtime().unwrap();
                    let resolved = ALLOC_LAZY.resolve(runtime).map_err(|e| e.to_string());
                    let _ = seen.set((resolved, alloc_error(&ALLOC_LAZY, runtime).unwrap()));
                    original.call((x,))
                },
            )
            .unwrap();
        let drive: extern "C" fn(i32) -> i32 = uco(runtime, "DriveHooked2");
        assert_eq!(drive(1), 0);
        hook.remove().unwrap();
        let (resolved, error) = outcome.get().expect("the hook ran");
        assert!(resolved.is_ok(), "{resolved:?}");
        assert_eq!(*error, 0, "the resolved binding's result");
    });
}
