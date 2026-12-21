#![cfg(all(feature = "coreclr", target_arch = "x86_64"))]

//! By-name typed hooking of a JIT-compiled managed method, mirroring
//! `hao-il2cpp-runtime`'s `method.hook`.

use hao::{
    dotnet::{
        entries::Method,
        il::{Emitter, OpCode},
        module::{ModuleKind, TargetRuntime},
        signature::{MethodSig, TypeSig},
    },
    Module,
};
use hao_runtime::{Original, Runtime};

/// `public static class Hooky.Math { public static int Add(int a, int b) => a + b; }`
fn math_assembly(name: &str) -> Vec<u8> {
    let mut module = Module::new(
        name,
        ModuleKind::Dll,
        TargetRuntime::NetCoreImplementation(9),
    );
    let ty = module.add_static_class(name, "Math").unwrap();
    ty.add_method(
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

/// Calls a static `int(int, int)` from outside managed code.
fn call(runtime: &Runtime, entry: usize, a: i32, b: i32) -> i32 {
    unsafe { runtime.invoke(entry, &[a as u64, b as u64]) }.unwrap() as i32
}

#[test]
fn hook_by_name_runs_callback_and_calls_original() {
    if hao_runtime::find_dotnet_root().is_none() {
        eprintln!("skipping: .NET is not installed");
        return;
    }
    let runtime = Runtime::coreclr().unwrap();
    runtime
        .load_assembly_bytes("HookAdd", &math_assembly("HookAdd"))
        .unwrap();

    // JIT the method and keep its callable entry.
    let add_ptr = runtime
        .method_pointer("HookAdd", "HookAdd.Math", "Add")
        .unwrap() as usize;
    let add = |a: i32, b: i32| call(&runtime, add_ptr, a, b);
    assert_eq!(add(2, 3), 5, "sanity: original adds");

    // Hook by name: the callback adds 100 on top of the original result.
    let hook = runtime
        .hook_method(
            "HookAdd",
            "HookAdd.Math",
            "Add",
            |a: i32, b: i32, original: Original<_, i32>| original.call((a, b)) + 100,
        )
        .expect("hook installed");

    assert_eq!(add(2, 3), 105, "the hook runs and can call the original");

    // Removing the hook restores the original behaviour.
    hook.remove().unwrap();
    assert_eq!(add(2, 3), 5, "original restored after remove");
}

/// `public static class Hooky.Math { public static int Sub(int a, int b) => a - b; }`
fn sub_assembly(name: &str) -> Vec<u8> {
    let mut module = Module::new(
        name,
        ModuleKind::Dll,
        TargetRuntime::NetCoreImplementation(9),
    );
    let ty = module.add_static_class(name, "Math").unwrap();
    ty.add_method(
        Method::public_static(
            "Sub",
            MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32, TypeSig::INT32]),
        )
        .with_body(Emitter::build(|e| {
            e.ldarg(0).ldarg(1).op(OpCode::Sub).ret();
        })),
    );
    module.write().unwrap()
}

#[test]
fn a_panicking_hook_callback_falls_back_to_the_original() {
    if hao_runtime::find_dotnet_root().is_none() {
        eprintln!("skipping: .NET is not installed");
        return;
    }
    let runtime = Runtime::coreclr().unwrap();
    runtime
        .load_assembly_bytes("HookSub", &sub_assembly("HookSub"))
        .unwrap();
    let sub_ptr = runtime
        .method_pointer("HookSub", "HookSub.Math", "Sub")
        .unwrap() as usize;
    let sub = |a: i32, b: i32| call(&runtime, sub_ptr, a, b);
    assert_eq!(sub(9, 4), 5, "sanity: original subtracts");

    let called = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let seen = called.clone();
    let hook = runtime
        .hook_method(
            "HookSub",
            "HookSub.Math",
            "Sub",
            move |_a: i32, _b: i32, _original: Original<_, i32>| -> i32 {
                seen.store(true, std::sync::atomic::Ordering::SeqCst);
                panic!("hook callback failure")
            },
        )
        .expect("hook installed");

    assert_eq!(sub(9, 4), 5, "the original's result replaces the panic");
    assert!(
        called.load(std::sync::atomic::Ordering::SeqCst),
        "the callback ran"
    );
    hook.remove().unwrap();
}
