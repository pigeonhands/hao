#![cfg(all(feature = "coreclr", unix, target_arch = "x86_64"))]

//! What a [`patch_call`](hao_runtime::rewrite::patch_call) import may leave in
//! the return register.
//!
//! The import is declared as returning nothing, so a native function that
//! returns nothing is free to leave anything there. Here the function standing
//! in for it leaves a negative number, which read as a status would be a
//! failure.

use std::{
    ffi::c_void,
    ptr::NonNull,
    sync::atomic::{AtomicBool, Ordering},
};

use hao::{
    dotnet::{
        entries::Method,
        il::Emitter,
        md::streams::tables_stream::MethodImplFlags,
        module::{ModuleKind, TargetRuntime},
        signature::{MethodSig, TypeSig},
    },
    Module,
};
use hao_runtime::Runtime;

const ASSEMBLY: &str = "PatchCallReturnProbe";
const TYPE: &str = "PatchCallReturnProbe.Ops";
const LIBRARY: &str = "libc.so.6";
const SYMBOL: &str = "endprotoent";

/// ```csharp
/// public static class PatchCallReturnProbe.Ops {
///     [NoInlining] public static void Tick() { }   // rewritten to call the import first
/// }
/// ```
fn probe_assembly() -> Vec<u8> {
    let mut module = Module::new(
        ASSEMBLY,
        ModuleKind::Dll,
        TargetRuntime::NetCoreImplementation(9),
    );
    let ty = module.add_static_class(ASSEMBLY, "Ops").unwrap();
    let mut tick = Method::public_static("Tick", MethodSig::new_static(TypeSig::VOID, vec![]))
        .with_body(Emitter::build(|e| {
            e.ret();
        }));
    tick.impl_flags |= MethodImplFlags::NoInlining;
    ty.add_method(tick);
    module.write().unwrap()
}

static REACHED: AtomicBool = AtomicBool::new(false);

/// Runs in place of the imported function. Its result is what a function
/// returning nothing happened to leave in the return register.
extern "C" fn leaves_a_negative_number() -> i32 {
    REACHED.store(true, Ordering::SeqCst);
    0x8000_4005_u32 as i32
}

#[test]
fn what_the_import_leaves_in_the_return_register_is_ignored() {
    if hao_runtime::find_dotnet_root().is_none() {
        eprintln!("skipping: .NET is not installed");
        return;
    }
    let Ok(imported) = native::Library::find_symbol(None, c"endprotoent") else {
        eprintln!("skipping: the C library has no {SYMBOL}");
        return;
    };
    let detour = NonNull::new(leaves_a_negative_number as *const () as *mut c_void).unwrap();
    // SAFETY: `endprotoent` takes nothing and its caller reads no result, and
    // nothing in this process calls it but the rewritten method.
    unsafe { hooking::detour_raw(imported, detour, None) }
        .unwrap()
        .leak();

    let patched =
        hao_runtime::rewrite::patch_call(&probe_assembly(), TYPE, "Tick", LIBRARY, SYMBOL).unwrap();
    let runtime = Runtime::coreclr().unwrap();
    runtime.load_assembly_bytes(ASSEMBLY, &patched).unwrap();
    let tick = runtime.method_pointer(ASSEMBLY, TYPE, "Tick").unwrap() as usize;

    // SAFETY: `Tick()` takes nothing.
    let outcome = unsafe { runtime.invoke(tick, &[]) };
    assert!(
        REACHED.load(Ordering::SeqCst),
        "Tick did not call the import"
    );
    outcome.expect("the import's return register was read as a status");
}
