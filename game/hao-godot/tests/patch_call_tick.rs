#![cfg(all(unix, target_arch = "x86_64"))]

//! The pump a rewritten method reaches through its import: per-frame callbacks
//! run outside managed code there, and their binding calls work. Its own test
//! binary: the lifecycle callbacks are process-global.
//!
//! The rewrite binds the pump by library and symbol name. A test binary
//! exports nothing, so the import names a C library function nothing else
//! here calls, and that function is detoured to [`hao_godot_tick`].

use std::{
    ffi::c_void,
    ptr::NonNull,
    sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering},
};

use hao::dotnet::md::streams::tables_stream::MethodImplFlags;
use hao::prelude::*;
use hao_godot::lifecycle::{self, hao_godot_tick};
use hao_runtime::{Binding, Runtime};

const ASSEMBLY: &str = "TickProbe";
const TYPE: &str = "TickProbe.Ops";
const LIBRARY: &str = "libc.so.6";

// SAFETY: `static int Add(int, int)`, called with two integers.
static ADD: Binding = unsafe { Binding::new(ASSEMBLY, TYPE, "Add", 2) };

/// ```csharp
/// public static class TickProbe.Ops {
///     [NoInlining] public static void Frame() { }   // rewritten to call the import first
///     public static int Add(int a, int b) => a + b;
/// }
/// ```
fn probe_assembly() -> Vec<u8> {
    let mut module = Module::new(
        ASSEMBLY,
        ModuleKind::Dll,
        TargetRuntime::NetCoreImplementation(9),
    );
    let ops = module.add_static_class(ASSEMBLY, "Ops").unwrap();
    let mut frame = Method::public_static("Frame", MethodSig::new_static(TypeSig::VOID, vec![]))
        .with_body(Emitter::build(|e| {
            e.ret();
        }));
    frame.impl_flags |= MethodImplFlags::NoInlining;
    ops.add_method(frame);
    ops.add_method(
        Method::public_static(
            "Add",
            MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32, TypeSig::INT32]),
        )
        .with_body(Emitter::build(|e| {
            e.ldarg(0).ldarg(1).op(OpCode::Add).ret();
        })),
    );
    module.write().unwrap()
}

#[test]
fn callbacks_of_a_rewritten_method_run_outside_managed_code() {
    if hao_runtime::find_dotnet_root().is_none() {
        eprintln!("skipping: .NET is not installed");
        return;
    }
    let pump = NonNull::new(hao_godot_tick as *const () as *mut c_void).unwrap();
    // SAFETY: both functions take and return nothing.
    let Ok(mut hook) = (unsafe { hooking::Hook::create_by_name(None, c"endprotoent", pump) })
    else {
        eprintln!("skipping: the C library has no endprotoent");
        return;
    };
    unsafe { hook.apply_hook() }.unwrap();
    hook.leak();

    let runtime = Runtime::coreclr().unwrap();
    let rewritten =
        hao_runtime::rewrite::patch_call(&probe_assembly(), TYPE, "Frame", LIBRARY, "endprotoent")
            .unwrap();
    runtime.load_assembly_bytes(ASSEMBLY, &rewritten).unwrap();
    hao_runtime::set_runtime(runtime.clone()).ok().unwrap();
    runtime.resolve_all(&[&ADD]).unwrap();
    let frame = runtime.method_pointer(ASSEMBLY, TYPE, "Frame").unwrap() as usize;

    static TICKS: AtomicUsize = AtomicUsize::new(0);
    static COOPERATIVE: AtomicBool = AtomicBool::new(false);
    static SUM: AtomicI64 = AtomicI64::new(-1);
    lifecycle::on_process(|| {
        TICKS.fetch_add(1, Ordering::SeqCst);
        if hao_runtime::gc_mode::is_cooperative() {
            // A binding call would run managed code the collector doesn't
            // wait for.
            COOPERATIVE.store(true, Ordering::SeqCst);
            return;
        }
        let runtime = hao_runtime::runtime().unwrap();
        SUM.store(ADD.call2(runtime, 40, 2).unwrap() as i64, Ordering::SeqCst);
    });

    // SAFETY: `Frame()`, called with nothing.
    unsafe { runtime.invoke(frame, &[]) }.unwrap();
    assert_eq!(TICKS.load(Ordering::SeqCst), 1, "one tick per call");
    assert!(
        !COOPERATIVE.load(Ordering::SeqCst),
        "an import is reached through a P/Invoke, in preemptive mode"
    );
    assert_eq!(SUM.load(Ordering::SeqCst), 42);
}
