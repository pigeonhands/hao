#![cfg(feature = "coreclr")]

//! Typed, marshalling [`Runtime::call`] over a JIT-compiled managed method:
//! mixed integer/float arguments and a managed-string round trip.

use hao::{
    dotnet::{
        entries::Method,
        il::{Emitter, OpCode},
        module::{ModuleKind, TargetRuntime},
        signature::{MethodSig, PrimitiveType, TypeSig},
    },
    Module,
};
use hao_runtime::{ClrObject, Runtime};

/// `float` / `System.Single` — no `TypeSig` constant for it.
const FLOAT32: TypeSig = TypeSig::Primitive(PrimitiveType::R4);

/// ```csharp
/// public static class Calc.Ops {
///     public static double Mix(int a, double b, float c) => a + b + c;
///     public static bool    Id(bool b) => b;
///     public static string  Echo(string s) => s;
/// }
/// ```
fn calc_assembly(name: &str) -> Vec<u8> {
    let mut module = Module::new(
        name,
        ModuleKind::Dll,
        TargetRuntime::NetCoreImplementation(9),
    );
    let ops = module.add_static_class(name, "Ops").unwrap();

    ops.add_method(
        Method::public_static(
            "Mix",
            MethodSig::new_static(
                TypeSig::FLOAT64,
                vec![TypeSig::INT32, TypeSig::FLOAT64, FLOAT32],
            ),
        )
        .with_body(Emitter::build(|e| {
            // (double)a + b + (double)c
            e.ldarg(0)
                .op(OpCode::Conv_R8)
                .ldarg(1)
                .op(OpCode::Add)
                .ldarg(2)
                .op(OpCode::Conv_R8)
                .op(OpCode::Add)
                .ret();
        })),
    );

    ops.add_method(
        Method::public_static(
            "Id",
            MethodSig::new_static(TypeSig::BOOL, vec![TypeSig::BOOL]),
        )
        .with_body(Emitter::build(|e| {
            e.ldarg(0).ret();
        })),
    );

    ops.add_method(
        Method::public_static(
            "Echo",
            MethodSig::new_static(TypeSig::STRING, vec![TypeSig::STRING]),
        )
        .with_body(Emitter::build(|e| {
            e.ldarg(0).ret();
        })),
    );

    module.write().unwrap()
}

#[test]
fn typed_call_marshals_mixed_and_bool_arguments() {
    if hao_runtime::find_dotnet_root().is_none() {
        eprintln!("skipping: .NET is not installed");
        return;
    }
    let runtime = Runtime::coreclr().unwrap();
    runtime
        .load_assembly_bytes("CalcMixed", &calc_assembly("CalcMixed"))
        .unwrap();

    let mix = runtime
        .method_pointer("CalcMixed", "CalcMixed.Ops", "Mix")
        .unwrap() as usize;
    // The raw `invoke` can't pass the double/float arguments; the typed `call`
    // routes them through the correct registers.
    // SAFETY (each call): the argument and return types match the method.
    let r: f64 = unsafe { runtime.call(mix, (2i32, 3.5f64, 1.25f32)) }.unwrap();
    assert_eq!(r, 6.75);

    let id = runtime
        .method_pointer("CalcMixed", "CalcMixed.Ops", "Id")
        .unwrap() as usize;
    assert!(unsafe { runtime.call::<_, bool>(id, (true,)) }.unwrap());
    assert!(!unsafe { runtime.call::<_, bool>(id, (false,)) }.unwrap());
}

#[test]
fn typed_call_round_trips_a_managed_string() {
    if hao_runtime::find_dotnet_root().is_none() {
        eprintln!("skipping: .NET is not installed");
        return;
    }
    let runtime = Runtime::coreclr().unwrap();
    runtime
        .load_assembly_bytes("CalcString", &calc_assembly("CalcString"))
        .unwrap();

    let echo = runtime
        .method_pointer("CalcString", "CalcString.Ops", "Echo")
        .unwrap() as usize;

    // Rust &str -> managed string -> through the method -> back to a Rust String,
    // with no managed allocation between the make and the call to move it.
    let argument = runtime.new_managed_string("hello from rust").unwrap();
    // SAFETY: `Echo(string) -> string`, passed a just-made string.
    let returned: ClrObject = unsafe { runtime.call(echo, (argument,)) }.unwrap();
    assert_eq!(
        runtime.read_managed_string(returned).unwrap().as_deref(),
        Some("hello from rust")
    );
}
