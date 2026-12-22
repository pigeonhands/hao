#![cfg(all(feature = "coreclr", unix, target_arch = "x86_64"))]

//! Which GC mode a thread is in inside the native function that a
//! [`patch_call`](hao_runtime::rewrite::patch_call) rewrite calls.
//!
//! A managed `Tick()` is rewritten with `patch_call` and called from Rust. The
//! native function it reaches then finds out, from the inside:
//!
//! - whether collections another thread forces complete while this thread stays
//!   in native code (they can't while a thread is in cooperative mode and never
//!   reaches a safepoint);
//! - whether an `[UnmanagedCallersOnly]` method can be entered (a fatal error
//!   from a cooperative thread), which is the route [`Runtime::invoke`] and
//!   [`Binding`](hao_runtime::Binding) calls take when the thread isn't marked
//!   cooperative.
//!
//! As a control, the same question is asked from a
//! [`hook_method_raw`](Runtime::hook_method_raw) detour, which managed code
//! jumps to with no transition: there the collections have to wait.
//!
//! The rewrite binds the native function by library and symbol name. A test
//! binary exports nothing, so the import names a C library function nothing
//! else here calls, and that function is detoured to the probe.

use std::{
    ffi::c_void,
    ptr::NonNull,
    sync::{
        atomic::{AtomicBool, AtomicI64, Ordering},
        OnceLock,
    },
    time::{Duration, Instant},
};

use hao::{
    dotnet::{
        entries::{well_known::GcMethod, Method},
        il::{Emitter, OpCode},
        md::streams::tables_stream::MethodImplFlags,
        module::{ModuleKind, TargetRuntime},
        signature::{MethodSig, TypeSig},
    },
    Module,
};
use hao_runtime::Runtime;

const ASSEMBLY: &str = "PatchCallProbe";
const TYPE: &str = "PatchCallProbe.Ops";
/// The C library the rewritten method imports from, and the function in it
/// that stands in for a mod's exported pump.
const LIBRARY: &str = "libc.so.6";
const SYMBOL: &str = "endprotoent";

/// ```csharp
/// public static class PatchCallProbe.Ops {
///     [NoInlining] public static void Tick() { }   // rewritten to call the import first
///     public static int Add(int a, int b) => a + b;
///     public static void Collect(int count) { while (count-- > 0) GC.Collect(); }
///     [NoInlining] public static int Detoured(int x) => x + 1;   // long enough to patch
/// }
/// ```
fn probe_assembly() -> Vec<u8> {
    let mut module = Module::new(
        ASSEMBLY,
        ModuleKind::Dll,
        TargetRuntime::NetCoreImplementation(9),
    );
    let collect = module.import_well_known_method(GcMethod::Collect).unwrap();
    let ty = module.add_static_class(ASSEMBLY, "Ops").unwrap();
    let mut tick = Method::public_static("Tick", MethodSig::new_static(TypeSig::VOID, vec![]))
        .with_body(Emitter::build(|e| {
            e.ret();
        }));
    tick.impl_flags |= MethodImplFlags::NoInlining;
    ty.add_method(tick);
    ty.add_method(
        Method::public_static(
            "Add",
            MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32, TypeSig::INT32]),
        )
        .with_body(Emitter::build(|e| {
            e.ldarg(0).ldarg(1).op(OpCode::Add).ret();
        })),
    );
    ty.add_method(
        Method::public_static(
            "Collect",
            MethodSig::new_static(TypeSig::VOID, vec![TypeSig::INT32]),
        )
        .with_body(Emitter::build(|e| {
            let (top, end) = (e.label(), e.label());
            e.mark(top);
            e.ldarg(0).ldc_i4(0).branch(OpCode::Ble, end);
            e.call(collect.clone());
            e.ldarg(0).ldc_i4(1).op(OpCode::Sub).starg(0);
            e.branch(OpCode::Br, top);
            e.mark(end);
            e.ret();
        })),
    );
    let mut detoured = Method::public_static(
        "Detoured",
        MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]),
    )
    .with_body(Emitter::build(|e| {
        // x == (x / 7) * 7 + x % 7
        e.ldarg(0)
            .ldc_i4(7)
            .op(OpCode::Div)
            .ldc_i4(7)
            .op(OpCode::Mul);
        e.ldarg(0).ldc_i4(7).op(OpCode::Rem).op(OpCode::Add);
        e.ldc_i4(1).op(OpCode::Add).ret();
    }));
    detoured.impl_flags |= MethodImplFlags::NoInlining;
    ty.add_method(detoured);
    module.write().unwrap()
}

static RUNTIME: OnceLock<Runtime> = OnceLock::new();
/// The entry points of `Add` and `Collect`, resolved before `Tick` runs.
static ADD: AtomicI64 = AtomicI64::new(0);
static COLLECT: AtomicI64 = AtomicI64::new(0);

/// What the probe saw.
static REACHED: AtomicBool = AtomicBool::new(false);
static COLLECTIONS_COMPLETED: AtomicBool = AtomicBool::new(false);
static SUM_THROUGH_UNMANAGED_CALLERS_ONLY: AtomicI64 = AtomicI64::new(-1);

/// Whether collections another thread forces complete within `patience`
/// while the calling thread stays in native code.
fn collections_complete_within(patience: Duration) -> bool {
    let runtime = RUNTIME.get().unwrap();
    let collect = COLLECT.load(Ordering::SeqCst) as usize;
    let done = std::sync::Arc::new(AtomicBool::new(false));
    let finished = done.clone();
    std::thread::spawn(move || {
        // SAFETY: `Collect(int)`, called with one integer.
        unsafe { runtime.invoke(collect, &[8]) }.unwrap();
        finished.store(true, Ordering::SeqCst);
    });
    let deadline = Instant::now() + patience;
    while !done.load(Ordering::SeqCst) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    done.load(Ordering::SeqCst)
}

/// Runs in place of the imported function, on the thread inside `Tick`.
extern "C" fn inside_patched_call() {
    REACHED.store(true, Ordering::SeqCst);
    let runtime = RUNTIME.get().unwrap();
    let completed = collections_complete_within(Duration::from_secs(10));
    COLLECTIONS_COMPLETED.store(completed, Ordering::SeqCst);
    eprintln!("collections completed while inside the patched call: {completed}");
    if !completed {
        // Cooperative: entering an `[UnmanagedCallersOnly]` method from here
        // would be fatal, so leave that unprobed.
        return;
    }

    // SAFETY: `Add(int, int)`, called with two integers.
    let sum = unsafe { runtime.invoke(ADD.load(Ordering::SeqCst) as usize, &[40, 2]) }.unwrap();
    SUM_THROUGH_UNMANAGED_CALLERS_ONLY.store(sum as i64, Ordering::SeqCst);
    eprintln!("a call through an [UnmanagedCallersOnly] helper returned {sum}");
}

static COLLECTIONS_COMPLETED_IN_RAW_DETOUR: AtomicBool = AtomicBool::new(true);

/// Runs in place of `Detoured`, jumped to from managed code.
extern "C" fn raw_detour(x: i32) -> i32 {
    let completed = collections_complete_within(Duration::from_secs(2));
    COLLECTIONS_COMPLETED_IN_RAW_DETOUR.store(completed, Ordering::SeqCst);
    eprintln!("collections completed while inside the raw detour: {completed}");
    x + 1
}

#[test]
fn a_patch_call_target_runs_in_preemptive_mode() {
    const IN_CHILD: &str = "HAO_PATCH_CALL_PROBE_CHILD";
    if hao_runtime::find_dotnet_root().is_none() {
        eprintln!("skipping: .NET is not installed");
        return;
    }
    let Ok(imported) = native::Library::find_symbol(None, c"endprotoent") else {
        eprintln!("skipping: the C library has no {SYMBOL}");
        return;
    };
    if std::env::var_os(IN_CHILD).is_none() {
        // In a process of its own: a wrong GC mode is a hang or a fatal error.
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "a_patch_call_target_runs_in_preemptive_mode",
                "--nocapture",
            ])
            .env(IN_CHILD, "1")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "the probe failed ({:?}):\n{}\n{}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }

    let detour = NonNull::new(inside_patched_call as *const () as *mut c_void).unwrap();
    // SAFETY: `endprotoent` is `void endprotoent(void)`, like the detour, and
    // nothing in this process calls it but the rewritten method.
    unsafe { hooking::detour_raw(imported, detour, None) }
        .unwrap()
        .leak();

    let patched =
        hao_runtime::rewrite::patch_call(&probe_assembly(), TYPE, "Tick", LIBRARY, SYMBOL).unwrap();
    let runtime = RUNTIME.get_or_init(|| Runtime::coreclr().unwrap());
    runtime.load_assembly_bytes(ASSEMBLY, &patched).unwrap();
    let entry = |method| runtime.method_pointer(ASSEMBLY, TYPE, method).unwrap() as i64;
    ADD.store(entry("Add"), Ordering::SeqCst);
    COLLECT.store(entry("Collect"), Ordering::SeqCst);
    let tick = entry("Tick") as usize;

    // SAFETY: `Tick()` takes nothing.
    unsafe { runtime.invoke(tick, &[]) }.unwrap();

    assert!(
        REACHED.load(Ordering::SeqCst),
        "Tick did not call the import"
    );
    assert!(
        COLLECTIONS_COMPLETED.load(Ordering::SeqCst),
        "collections waited for the thread inside the patched call: it is in cooperative mode"
    );
    assert_eq!(
        SUM_THROUGH_UNMANAGED_CALLERS_ONLY.load(Ordering::SeqCst),
        42
    );

    // The control: the same wait from a detour with no transition before it.
    let detoured = entry("Detoured") as usize;
    // SAFETY: `raw_detour` has `Detoured`'s signature and stays alive.
    let hook = unsafe {
        runtime.hook_method_raw(
            ASSEMBLY,
            TYPE,
            "Detoured",
            raw_detour as *const () as *mut u8,
        )
    }
    .unwrap();
    // SAFETY: `Detoured(int)`, called with one integer.
    assert_eq!(
        unsafe { runtime.invoke(detoured, &[41]) }.unwrap() as i32,
        42
    );
    assert!(
        !COLLECTIONS_COMPLETED_IN_RAW_DETOUR.load(Ordering::SeqCst),
        "collections did not wait for a thread in cooperative mode: the probe can't tell the modes apart"
    );
    drop(hook);
}
