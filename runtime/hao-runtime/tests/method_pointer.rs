//! Calling methods that are NOT `[UnmanagedCallersOnly]`: hao-runtime JITs them
//! by reflection and hands back a native entry point. Also checks that IL
//! patched before loading takes effect when the method is JIT-compiled.

#![cfg(feature = "coreclr")]

use hao::{
    dotnet::{
        entries::Method,
        il::{Emitter, OpCode},
        module::{ModuleKind, TargetRuntime},
        signature::{MethodSig, TypeSig},
    },
    Module,
};
use hao_runtime::Runtime;

/// ```csharp
/// public static class Plain.Math {
///     public static int Add(int a, int b) => a + b;          // no [UnmanagedCallersOnly]
///     public static int Triple(int n) => n * 2;              // patched to n * 3 below
/// }
/// ```
fn plain_module() -> Module {
    plain_module_named("Plain")
}

/// [`plain_module`] as assembly and namespace `name`.
fn plain_module_named(name: &str) -> Module {
    let mut module = Module::new(
        name,
        ModuleKind::Dll,
        TargetRuntime::NetCoreImplementation(9),
    );
    let math = module.add_static_class(name, "Math").unwrap();
    let signature = |params| MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32; params]);
    math.add_method(
        Method::public_static("Add", signature(2)).with_body(Emitter::build(|e| {
            e.ldarg(0).ldarg(1).op(OpCode::Add).ret();
        })),
    );
    math.add_method(
        Method::public_static("Triple", signature(1)).with_body(Emitter::build(|e| {
            e.ldarg(0).ldc_i4(2).op(OpCode::Mul).ret();
        })),
    );
    module
}

#[test]
fn calls_methods_without_unmanaged_callers_only() {
    if hao_runtime::find_dotnet_root().is_none() {
        eprintln!("skipping: .NET is not installed");
        return;
    }
    let runtime = Runtime::coreclr().unwrap();

    let module = plain_module();
    // Patch Triple to multiply by 3 before loading; the JIT compiles the patched IL.
    module
        .find_method("Plain.Math", "Triple")
        .unwrap()
        .edit_body(|body| {
            let index = body.position(|i| i.opcode == OpCode::Ldc_I4_2).unwrap();
            body.instructions[index] = hao::dotnet::il::Instruction::ldc_i4(3);
        });
    runtime.load_module(&module).unwrap();

    // Neither method is [UnmanagedCallersOnly], so function_pointer can't call them...
    assert!(runtime
        .function_pointer("Plain", "Plain.Math", "Add")
        .is_err());

    // ...but method_pointer JITs and returns a callable entry point.
    let add: extern "C" fn(i32, i32) -> i32 = unsafe {
        std::mem::transmute(
            runtime
                .method_pointer("Plain", "Plain.Math", "Add")
                .unwrap(),
        )
    };
    assert_eq!(add(40, 2), 42);

    let triple: extern "C" fn(i32) -> i32 = unsafe {
        std::mem::transmute(
            runtime
                .method_pointer("Plain", "Plain.Math", "Triple")
                .unwrap(),
        )
    };
    assert_eq!(triple(10), 30, "the patched IL should run");

    assert!(runtime
        .method_pointer("Plain", "Plain.Math", "Missing")
        .is_err());
}

/// Lookups are cached: a repeated one is answered without calling into the
/// loader, so it works even where loader calls are refused (a thread marked as
/// inside managed code), while a new one is still refused there.
#[test]
fn repeated_lookups_are_served_from_the_cache() {
    if hao_runtime::find_dotnet_root().is_none() {
        eprintln!("skipping: .NET is not installed");
        return;
    }
    let runtime = Runtime::coreclr().unwrap();
    runtime
        .load_module(&plain_module_named("PlainCached"))
        .unwrap();
    let first = runtime
        .method_pointer("PlainCached", "PlainCached.Math", "Add")
        .unwrap();
    let loaded = runtime
        .find_method_from_loaded("PlainCached", "PlainCached.Math", "Add", 2)
        .unwrap();

    // No managed code runs under the mark; it only makes loader calls refuse.
    let _cooperative = unsafe { hao_runtime::gc_mode::CooperativeScope::enter() };
    assert_eq!(
        runtime
            .method_pointer("PlainCached", "PlainCached.Math", "Add")
            .unwrap(),
        first
    );
    assert_eq!(
        runtime
            .find_method_from_loaded("PlainCached", "PlainCached.Math", "Add", 2)
            .unwrap(),
        loaded
    );
    assert!(runtime
        .method_pointer("PlainCached", "PlainCached.Math", "Triple")
        .is_err());
}

#[test]
fn type_and_method_names_list_a_loaded_assembly() {
    if hao_runtime::find_dotnet_root().is_none() {
        eprintln!("skipping: .NET is not installed");
        return;
    }
    let runtime = Runtime::coreclr().unwrap();
    runtime
        .load_module(&plain_module_named("PlainNames"))
        .unwrap();
    let types = runtime.type_names("PlainNames").unwrap();
    assert!(types.contains(&"PlainNames.Math".to_string()), "{types:?}");
    let mut methods = runtime
        .method_names("PlainNames", "PlainNames.Math")
        .unwrap();
    methods.sort();
    assert!(methods.contains(&"Add".to_string()), "{methods:?}");
    assert!(methods.contains(&"Triple".to_string()), "{methods:?}");
    assert!(methods
        .iter()
        .all(|name| !name.is_empty() && !name.contains('\n')));
}
