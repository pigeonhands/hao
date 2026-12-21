#![cfg(all(feature = "coreclr", target_arch = "x86_64"))]

//! Hooks methods while the runtime compiles others.
//!
//! The runtime writes new code through short-lived writable views of its code
//! pages. A hook written through one of them can crash, or be lost, when the
//! runtime takes the view away.

use hao::{
    dotnet::{
        entries::Method,
        il::{Emitter, OpCode},
        module::{ModuleKind, TargetRuntime},
        signature::{MethodSig, TypeSig},
    },
    Module,
};
use hao_runtime::{MethodHook, Original, Runtime};

const ASSEMBLY: &str = "HookWhileCompiling";
const TYPE: &str = "HookWhileCompiling.Work";
const METHODS: i32 = 600;
const THREADS: i32 = 8;

/// `public static class Work { public static int M0(int x) => x * 3 + 0; ... }`
fn many_methods() -> Vec<u8> {
    let mut module = Module::new(
        ASSEMBLY,
        ModuleKind::Dll,
        TargetRuntime::NetCoreImplementation(9),
    );
    let ty = module.add_static_class(ASSEMBLY, "Work").unwrap();
    for index in 0..METHODS {
        ty.add_method(
            Method::public_static(
                format!("M{index}"),
                MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]),
            )
            .with_body(Emitter::build(|e| {
                e.ldarg(0).ldc_i4(3).op(OpCode::Mul);
                e.ldc_i4(index).op(OpCode::Add).ret();
            })),
        );
    }
    module.write().unwrap()
}

/// Compiles method `index` if needed, and calls it with 1.
fn call(runtime: &Runtime, index: i32) -> i32 {
    let entry = runtime
        .method_pointer(ASSEMBLY, TYPE, &format!("M{index}"))
        .unwrap();
    unsafe { runtime.invoke(entry as usize, &[1]) }.unwrap() as i32
}

enum Fate {
    NotHooked,
    Hooked,
    /// Hooked, then unhooked.
    Unhooked,
}

fn fate(index: i32) -> Fate {
    match index % 3 {
        0 => Fate::NotHooked,
        1 => Fate::Hooked,
        _ => Fate::Unhooked,
    }
}

/// What `call` returns for a method once its fate is settled.
fn expected(index: i32) -> i32 {
    match fate(index) {
        Fate::Hooked => 1003 + index,
        Fate::NotHooked | Fate::Unhooked => 3 + index,
    }
}

fn hook(runtime: &Runtime, index: i32) -> MethodHook {
    runtime
        .hook_method(
            ASSEMBLY,
            TYPE,
            &format!("M{index}"),
            |x: i32, original: Original<_, i32>| original.call((x,)) + 1000,
        )
        .unwrap()
}

#[test]
fn hooking_does_not_disturb_the_code_the_runtime_writes() {
    if hao_runtime::find_dotnet_root().is_none() {
        eprintln!("skipping: .NET is not installed");
        return;
    }
    let runtime = Runtime::coreclr().unwrap();
    runtime
        .load_assembly_bytes(ASSEMBLY, &many_methods())
        .unwrap();
    // Neighbouring methods, so usually ones on the same page, go to different
    // threads.
    std::thread::scope(|scope| {
        for thread in 0..THREADS {
            let runtime = &runtime;
            scope.spawn(move || {
                for index in (thread..METHODS).step_by(THREADS as usize) {
                    match fate(index) {
                        Fate::NotHooked => {}
                        Fate::Hooked => std::mem::forget(hook(runtime, index)),
                        Fate::Unhooked => {
                            let hook = hook(runtime, index);
                            assert_eq!(call(runtime, index), 1003 + index, "M{index}, hooked");
                            hook.remove().unwrap();
                        }
                    }
                    assert_eq!(call(runtime, index), expected(index), "M{index}");
                }
            });
        }
    });
    for index in 0..METHODS {
        assert_eq!(call(&runtime, index), expected(index), "M{index}, after");
    }
}
