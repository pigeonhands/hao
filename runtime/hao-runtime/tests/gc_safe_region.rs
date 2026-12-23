#![cfg(all(feature = "coreclr", target_arch = "x86_64"))]

//! [`Runtime::in_gc_safe_region`] on CoreCLR: a thread outside managed code
//! just runs the closure, and a raw detour, which the collector takes for
//! managed code, waits in one without holding up a collection.

use std::sync::{
    atomic::{AtomicBool, Ordering},
    OnceLock,
};

use hao::{
    dotnet::{
        entries::{
            well_known::{GcMethod, SystemType},
            Method, TypeDef,
        },
        il::{Emitter, OpCode},
        md::streams::tables_stream::{MethodImplFlags, TypeAttributes},
        module::{ModuleKind, TargetRuntime},
        signature::{MethodSig, TypeSig},
    },
    Module,
};
use hao_runtime::{gc_mode, Runtime};

const ASSEMBLY: &str = "GcSafeRegion";
const TYPE: &str = "GcSafeRegion.Ops";

/// ```csharp
/// public static class GcSafeRegion.Ops {
///     public static void Collect() => GC.Collect();
///     [NoInlining] public static int Detoured(int x) => x + 1;   // long enough to patch
///     public static int CallDetoured(int x) => Detoured(x);
/// }
/// ```
fn assembly() -> Vec<u8> {
    let mut module = Module::new(
        ASSEMBLY,
        ModuleKind::Dll,
        TargetRuntime::NetCoreImplementation(9),
    );
    let collect = module.import_well_known_method(GcMethod::Collect).unwrap();
    let object = module.corlib_type(SystemType::Object).unwrap();
    let ops = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
        "GcSafeRegion",
        "Ops",
        Some(object),
    ));
    let add = |name: &str, signature: MethodSig, body: &dyn Fn(&mut Emitter)| {
        ops.add_method(Method::public_static(name, signature).with_body(Emitter::build(body)))
    };
    add(
        "Collect",
        MethodSig::new_static(TypeSig::VOID, vec![]),
        &|e| {
            e.call(collect.clone()).ret();
        },
    );
    let int_to_int = || MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]);
    let detoured = add("Detoured", int_to_int(), &|e| {
        // x == (x / 7) * 7 + x % 7
        e.ldarg(0)
            .ldc_i4(7)
            .op(OpCode::Div)
            .ldc_i4(7)
            .op(OpCode::Mul);
        e.ldarg(0).ldc_i4(7).op(OpCode::Rem).op(OpCode::Add);
        e.ldc_i4(1).op(OpCode::Add).ret();
    });
    detoured.get_mut().impl_flags |= MethodImplFlags::NoInlining;
    add("CallDetoured", int_to_int(), &|e| {
        e.ldarg(0).call(detoured.clone()).ret();
    });
    module.write().unwrap()
}

fn runtime() -> Option<&'static Runtime> {
    static RUNTIME: OnceLock<Option<Runtime>> = OnceLock::new();
    RUNTIME
        .get_or_init(|| {
            hao_runtime::find_dotnet_root()?;
            let runtime = Runtime::coreclr().unwrap();
            runtime.load_assembly_bytes(ASSEMBLY, &assembly()).unwrap();
            Some(runtime)
        })
        .as_ref()
}

fn entry(runtime: &Runtime, method: &str) -> usize {
    runtime.method_pointer(ASSEMBLY, TYPE, method).unwrap() as usize
}

#[test]
fn a_thread_outside_managed_code_just_runs_the_closure() {
    let Some(runtime) = runtime() else {
        eprintln!("skipping: .NET is not installed");
        return;
    };
    let collect = entry(runtime, "Collect");
    let returned = runtime.in_gc_safe_region(|| {
        // Calls into the runtime are as outside the region.
        unsafe { runtime.invoke(collect, &[]) }.unwrap();
        (gc_mode::is_cooperative(), 3)
    });
    assert_eq!(returned.unwrap(), (false, 3));

    let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        runtime.in_gc_safe_region(|| panic!("dropped it"))
    }));
    assert_eq!(
        panicked.unwrap_err().downcast_ref::<&str>(),
        Some(&"dropped it")
    );
}

/// Whether the detour's wait ended, and in which mode its closure ran.
static COLLECTED_DURING_THE_WAIT: AtomicBool = AtomicBool::new(false);
static COOPERATIVE_IN_THE_REGION: AtomicBool = AtomicBool::new(true);
static COOPERATIVE_AFTER_THE_REGION: AtomicBool = AtomicBool::new(false);

/// Runs in place of `Detoured`, jumped to from managed code: cooperative
/// mode. Starts a collection on another thread and waits for it; the
/// collection waits for this thread, unless the wait is in a GC-safe region.
extern "C" fn detour(x: i32) -> i32 {
    // SAFETY: managed code jumps here with no transition.
    let _mode = unsafe { gc_mode::CooperativeScope::enter() };
    let runtime = runtime().unwrap();
    let collect = entry_for_detour();
    let collector = std::thread::spawn(move || {
        // SAFETY: `GcSafeRegion.Ops::Collect()`.
        unsafe { runtime.invoke(collect, &[]) }.map(drop)
    });
    let joined = runtime.in_gc_safe_region(|| {
        COOPERATIVE_IN_THE_REGION.store(gc_mode::is_cooperative(), Ordering::SeqCst);
        collector.join()
    });
    joined.unwrap().unwrap().unwrap();
    COOPERATIVE_AFTER_THE_REGION.store(gc_mode::is_cooperative(), Ordering::SeqCst);
    COLLECTED_DURING_THE_WAIT.store(true, Ordering::SeqCst);
    x + 1
}

/// `Collect`'s entry point, looked up before the detour runs: a thread in
/// cooperative mode cannot look a method up.
static COLLECT: OnceLock<usize> = OnceLock::new();

fn entry_for_detour() -> usize {
    *COLLECT.get().unwrap()
}

/// Outside a GC-safe region the detour and the collection wait for each
/// other for good, so the test runs in a process that is given a minute.
#[test]
fn a_raw_detour_waits_in_a_gc_safe_region_without_holding_up_a_collection() {
    use std::{
        process::{Command, Stdio},
        time::{Duration, Instant},
    };

    const IN_CHILD: &str = "HAO_GC_SAFE_REGION_CHILD";
    const TEST: &str = "a_raw_detour_waits_in_a_gc_safe_region_without_holding_up_a_collection";
    if std::env::var_os(IN_CHILD).is_none() {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", TEST, "--nocapture"])
            .env(IN_CHILD, "1")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                assert!(status.success(), "the detour's process failed: {status:?}");
                return;
            }
            if Instant::now() >= deadline {
                child.kill().unwrap();
                child.wait().unwrap();
                panic!("the detour was still waiting after a minute");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    let Some(runtime) = runtime() else {
        eprintln!("skipping: .NET is not installed");
        return;
    };
    // Compiles what a cooperative thread needs to leave managed code.
    runtime.warm_try_call().unwrap();
    COLLECT.set(entry(runtime, "Collect")).unwrap();
    let call_detoured = entry(runtime, "CallDetoured");
    // SAFETY: `detour` has `Detoured`'s signature and stays alive.
    let _hook = unsafe {
        runtime.hook_method_raw(ASSEMBLY, TYPE, "Detoured", detour as *const () as *mut u8)
    }
    .unwrap();
    assert_eq!(
        unsafe { runtime.invoke(call_detoured, &[41]) }.unwrap() as i32,
        42
    );
    assert!(COLLECTED_DURING_THE_WAIT.load(Ordering::SeqCst));
    assert!(!COOPERATIVE_IN_THE_REGION.load(Ordering::SeqCst));
    assert!(COOPERATIVE_AFTER_THE_REGION.load(Ordering::SeqCst));
}
