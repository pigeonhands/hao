#![cfg(all(feature = "coreclr", target_arch = "x86_64"))]

//! A hook that can't be installed leaves nothing behind: the callback it was
//! given is dropped with the error.

use std::sync::Arc;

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
use hao_runtime::{CoreClrOptions, Original, Runtime};

const ASSEMBLY: &str = "HookFailure";

/// ```csharp
/// public static class HookFailure.Ops {
///     [NoInlining] public static void Empty() { }   // optimized: a lone `ret`
/// }
/// ```
fn assembly() -> Vec<u8> {
    let mut module = Module::new(
        ASSEMBLY,
        ModuleKind::Dll,
        TargetRuntime::NetCoreImplementation(9),
    );
    let ty = module.add_static_class(ASSEMBLY, "Ops").unwrap();
    let mut empty = Method::public_static("Empty", MethodSig::new_static(TypeSig::VOID, vec![]))
        .with_body(Emitter::build(|e| {
            e.ret();
        }));
    empty.impl_flags |= MethodImplFlags::NoInlining;
    ty.add_method(empty);
    module.write().unwrap()
}

#[test]
fn a_hook_that_cannot_be_installed_drops_its_callback() {
    if hao_runtime::find_dotnet_root().is_none() {
        eprintln!("skipping: .NET is not installed");
        return;
    }
    // Optimized from the first call, so the method's code is one byte long.
    let runtime = Runtime::coreclr_with(&CoreClrOptions {
        tiered_compilation: Some(false),
        ..Default::default()
    })
    .unwrap();
    runtime.load_assembly_bytes(ASSEMBLY, &assembly()).unwrap();

    let held = Arc::new(());
    let captured = held.clone();
    let result = runtime.hook_method(
        ASSEMBLY,
        "HookFailure.Ops",
        "Empty",
        move |original: Original<_, ()>| {
            let _ = &captured;
            original.call(())
        },
    );
    let error = result
        .err()
        .expect("a one-byte method has no room for the patch");
    assert_eq!(
        Arc::strong_count(&held),
        1,
        "the callback outlived the failed hook ({error})"
    );
}
