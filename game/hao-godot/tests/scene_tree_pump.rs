#![cfg(target_arch = "x86_64")]

//! The native pump on `SceneTree`, against a stand-in `GodotSharp` whose
//! `InvokeGodotClassMethod` has the real one's signature. Its own test binary:
//! the pump is process-global.

use std::sync::atomic::{AtomicUsize, Ordering};

use hao::dotnet::md::streams::tables_stream::MethodImplFlags;
use hao::prelude::well_known::{ObjectMethod, SystemRuntimeInteropServicesType, SystemType};
use hao::prelude::*;
use hao_godot::lifecycle;
use hao_runtime::Runtime;

/// ```csharp
/// namespace Godot;
/// public struct NativeVariantPtrArgs { void* args; int count; }
/// public class SceneTree {
///     public virtual bool InvokeGodotClassMethod(in long method, NativeVariantPtrArgs args, out long ret) {
///         ret = method + args.count;
///         return true;
///     }
///     // `ret` of one call on a new SceneTree, or -1 if it returned false.
///     [UnmanagedCallersOnly] public static long Frame(long method, int count);
/// }
/// ```
fn stand_in() -> Vec<u8> {
    let mut module = Module::new(
        "GodotSharp",
        ModuleKind::Dll,
        TargetRuntime::NetCoreImplementation(9),
    );
    let uco = module
        .corlib_attribute(SystemRuntimeInteropServicesType::UnmanagedCallersOnlyAttribute)
        .unwrap();
    let value_type = module.corlib_type(SystemType::ValueType).unwrap();
    let object = module.corlib_type(SystemType::Object).unwrap();
    let object_ctor = module.import_well_known_method(ObjectMethod::Ctor).unwrap();

    let args = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Sealed | TypeAttributes::SequentialLayout,
        "Godot",
        "NativeVariantPtrArgs",
        Some(value_type),
    ));
    let pointer = TypeSig::Ptr(Box::new(TypeSig::VOID));
    args.add_field(Field::new(
        FieldFlags::Public,
        "args",
        FieldSig::new(pointer),
    ));
    let count = args.add_field(Field::new(
        FieldFlags::Public,
        "count",
        FieldSig::new(TypeSig::INT32),
    ));
    let args = TypeSig::ValueType(TypeDefOrRef::TypeDef(args));

    let tree = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "Godot",
        "SceneTree",
        Some(object),
    ));
    let instance = |name: &str, signature: MethodSig, flags: MethodFlags, body| {
        let mut method = Method::public_static(name, signature).with_body(body);
        method.flags.remove(MethodFlags::Static);
        method.flags |= flags;
        // `Frame` knows the exact type and would inline the call past the hook.
        method.impl_flags |= MethodImplFlags::NoInlining;
        tree.add_method(method)
    };
    let ctor = instance(
        ".ctor",
        MethodSig::new_instance(TypeSig::VOID, vec![]),
        MethodFlags::SpecialName | MethodFlags::RTSpecialName,
        Emitter::build(|e| {
            e.ldarg(0).call(object_ctor).ret();
        }),
    );
    let by_ref = || TypeSig::ByRef(Box::new(TypeSig::INT64));
    let invoke = instance(
        "InvokeGodotClassMethod",
        MethodSig::new_instance(TypeSig::BOOL, vec![by_ref(), args.clone(), by_ref()]),
        MethodFlags::Virtual | MethodFlags::NewSlot,
        Emitter::build(|e| {
            e.ldarg(3).ldarg(1).op(OpCode::Ldind_I8);
            e.ldarga(2).ldfld(count.clone()).op(OpCode::Conv_I8);
            e.op(OpCode::Add).op(OpCode::Stind_I8);
            e.ldc_i4(1).ret();
        }),
    );
    tree.add_method(
        Method::public_static(
            "Frame",
            MethodSig::new_static(TypeSig::INT64, vec![TypeSig::INT64, TypeSig::INT32]),
        )
        .with_attribute(uco)
        .with_body(Emitter::build(|e| {
            let packed = e.declare_local(args.clone());
            let ret = e.declare_local(TypeSig::INT64);
            e.ldloca(packed).ldarg(1).stfld(count.clone());
            e.newobj(ctor);
            e.ldarga(0).ldloc(packed).ldloca(ret).callvirt(invoke);
            let ok = e.label();
            e.branch(OpCode::Brtrue, ok);
            e.ldc_i8(-1).ret();
            e.mark(ok);
            e.ldloc(ret).ret();
        })),
    );
    module.write().unwrap()
}

#[test]
fn the_scene_tree_pump_ticks_and_passes_the_call_on() {
    if hao_runtime::find_dotnet_root().is_none() {
        eprintln!("skipping: .NET is not installed");
        return;
    }
    let runtime = Runtime::coreclr().unwrap();
    runtime
        .load_assembly_bytes("GodotSharp", &stand_in())
        .unwrap();
    let frame: extern "C" fn(i64, i32) -> i64 = unsafe {
        std::mem::transmute(
            runtime
                .function_pointer("GodotSharp", "Godot.SceneTree", "Frame")
                .unwrap(),
        )
    };

    static TICKS: AtomicUsize = AtomicUsize::new(0);
    static OUTSIDE_MANAGED_CODE: AtomicUsize = AtomicUsize::new(0);
    lifecycle::on_process(|| {
        TICKS.fetch_add(1, Ordering::SeqCst);
        let outside = !hao_runtime::gc_mode::is_cooperative();
        OUTSIDE_MANAGED_CODE.fetch_add(outside as usize, Ordering::SeqCst);
    });
    // Too late to rewrite the assembly's IL: the method gets hooked instead.
    lifecycle::hook_scene_tree("unused");
    lifecycle::ensure_scene_tree_pump(&runtime).unwrap();
    lifecycle::ensure_scene_tree_pump(&runtime).unwrap();

    assert_eq!((frame(40, 2), frame(50, 3)), (42, 53));
    assert_eq!(TICKS.load(Ordering::SeqCst), 2, "one tick per call");
    assert_eq!(OUTSIDE_MANAGED_CODE.load(Ordering::SeqCst), 2);
    assert!(
        lifecycle::start_pump(frame as *const () as usize).is_err(),
        "a second pump"
    );
}
