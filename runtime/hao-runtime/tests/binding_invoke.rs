#![cfg(all(feature = "coreclr", target_arch = "x86_64"))]

//! Binding calls from a thread outside managed code go through the loader's
//! `[UnmanagedCallersOnly]` invoke helpers on CoreCLR, one per call shape. Each
//! shape must place its arguments and read its result as the managed ABI does,
//! and a managed exception must come back as an error.

use std::sync::OnceLock;

use hao::{
    dotnet::{
        entries::{well_known::SystemType, Entry, Field, Method, TypeDef, TypeDefOrRef},
        il::{Const, Emitter, OpCode},
        md::streams::tables_stream::{FieldFlags, MethodFlags, TypeAttributes},
        module::{ModuleKind, TargetRuntime},
        signature::{FieldSig, MethodSig, TypeSig},
    },
    Module,
};
use hao_runtime::{Binding, Error, Runtime, Vector2, Vector3};

const ASSEMBLY: &str = "InvokeShapes";
const TYPE: &str = "InvokeShapes.Calc";

/// `public struct InvokeShapes.<name> { public float F0, F1, …; }`.
fn float_struct(module: &mut Module, name: &str, count: usize) -> (TypeSig, Vec<Entry<Field>>) {
    let value_type = module.corlib_type(SystemType::ValueType).unwrap();
    let ty = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Sealed | TypeAttributes::SequentialLayout,
        ASSEMBLY,
        name,
        Some(value_type),
    ));
    let fields = (0..count)
        .map(|index| {
            ty.add_field(Field::new(
                FieldFlags::Public,
                format!("F{index}"),
                FieldSig::new(TypeSig::FLOAT32),
            ))
        })
        .collect();
    (TypeSig::ValueType(TypeDefOrRef::TypeDef(ty)), fields)
}

/// Emits `local = { values… }` for a float struct local and loads it.
fn build_struct(e: &mut Emitter, ty: &TypeSig, fields: &[Entry<Field>], values: &[f32]) {
    let local = e.declare_local(ty.clone());
    for (field, value) in fields.iter().zip(values) {
        e.ldloca(local)
            .load_const(&Const::R4(*value))
            .stfld(field.clone());
    }
    e.ldloc(local).ret();
}

/// Emits `Seen = Σ arg.F[k] * 10^(n-1-k)` for float struct argument `arg`.
fn store_weighted(e: &mut Emitter, arg: u16, fields: &[Entry<Field>], seen: &Entry<Field>) {
    let mut weight = 10f32.powi(fields.len() as i32 - 1);
    e.load_const(&Const::R4(0.0));
    for field in fields {
        e.ldarg(arg)
            .ldfld(field.clone())
            .load_const(&Const::R4(weight));
        e.op(OpCode::Mul).op(OpCode::Add);
        weight /= 10.0;
    }
    e.op(OpCode::Conv_R8).stsfld(seen.clone()).ret();
}

/// ```csharp
/// public class InvokeShapes.Calc {
///     static double Seen;
///     public float GetF32() => 1.5f;
///     public Float2 GetVec2() => new(1.5f, -2.25f);
///     public Float3 GetVec3() => new(1.5f, -2.25f, 3.125f);
///     public static Float4 GetVec4(int a) => new(a, a + 1, a + 2, a + 3);
///     public static double GetF64(long a, long b) => a + b + 0.5;
///     public static long Add(long a, long b) => a + b;
///     public void SetF32(float v) => Seen = v;
///     public void SetF64(double v) => Seen = v;
///     public void SetVec2(Float2 v) => Seen = v.F0 * 10 + v.F1;
///     public void SetVec3(Float3 v) => Seen = v.F0 * 100 + v.F1 * 10 + v.F2;
///     public static double GetSeen() => Seen;
///     public static long Throw() => throw null;
/// }
/// ```
/// The instance methods ignore `this`, so the tests pass 0 for it.
fn shapes_assembly() -> Vec<u8> {
    let mut module = Module::new(
        ASSEMBLY,
        ModuleKind::Dll,
        TargetRuntime::NetCoreImplementation(9),
    );
    let (float2, fields2) = float_struct(&mut module, "Float2", 2);
    let (float3, fields3) = float_struct(&mut module, "Float3", 3);
    let (float4, fields4) = float_struct(&mut module, "Float4", 4);
    let object = module.corlib_type(SystemType::Object).unwrap();
    let calc = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        ASSEMBLY,
        "Calc",
        Some(object),
    ));
    let seen = calc.add_field(Field::new(
        FieldFlags::Public | FieldFlags::Static,
        "Seen",
        FieldSig::new(TypeSig::FLOAT64),
    ));
    let instance = |name: &str, ret: TypeSig, params: Vec<TypeSig>| {
        Method::new(
            MethodFlags::Public | MethodFlags::HideBySig,
            name,
            MethodSig::new_instance(ret, params),
        )
    };

    calc.add_method(
        instance("GetF32", TypeSig::FLOAT32, vec![]).with_body(Emitter::build(|e| {
            e.load_const(&Const::R4(1.5)).ret();
        })),
    );
    calc.add_method(
        instance("GetVec2", float2.clone(), vec![]).with_body(Emitter::build(|e| {
            build_struct(e, &float2, &fields2, &[1.5, -2.25]);
        })),
    );
    calc.add_method(
        instance("GetVec3", float3.clone(), vec![]).with_body(Emitter::build(|e| {
            build_struct(e, &float3, &fields3, &[1.5, -2.25, 3.125]);
        })),
    );
    calc.add_method(
        Method::public_static(
            "GetVec4",
            MethodSig::new_static(float4.clone(), vec![TypeSig::INT32]),
        )
        .with_body(Emitter::build(|e| {
            let local = e.declare_local(float4.clone());
            for (offset, field) in fields4.iter().enumerate() {
                e.ldloca(local)
                    .ldarg(0)
                    .ldc_i4(offset as i32)
                    .op(OpCode::Add);
                e.op(OpCode::Conv_R4).stfld(field.clone());
            }
            e.ldloc(local).ret();
        })),
    );
    calc.add_method(
        Method::public_static(
            "GetF64",
            MethodSig::new_static(TypeSig::FLOAT64, vec![TypeSig::INT64, TypeSig::INT64]),
        )
        .with_body(Emitter::build(|e| {
            e.ldarg(0).ldarg(1).op(OpCode::Add).op(OpCode::Conv_R8);
            e.load_const(&Const::R8(0.5)).op(OpCode::Add).ret();
        })),
    );
    calc.add_method(
        Method::public_static(
            "Add",
            MethodSig::new_static(TypeSig::INT64, vec![TypeSig::INT64, TypeSig::INT64]),
        )
        .with_body(Emitter::build(|e| {
            e.ldarg(0).ldarg(1).op(OpCode::Add).ret();
        })),
    );
    for (name, ty) in [("SetF32", TypeSig::FLOAT32), ("SetF64", TypeSig::FLOAT64)] {
        let convert = ty == TypeSig::FLOAT32;
        calc.add_method(
            instance(name, TypeSig::VOID, vec![ty]).with_body(Emitter::build(|e| {
                e.ldarg(1);
                if convert {
                    e.op(OpCode::Conv_R8);
                }
                e.stsfld(seen.clone()).ret();
            })),
        );
    }
    calc.add_method(
        instance("SetVec2", TypeSig::VOID, vec![float2]).with_body(Emitter::build(|e| {
            store_weighted(e, 1, &fields2, &seen);
        })),
    );
    calc.add_method(
        instance("SetVec3", TypeSig::VOID, vec![float3]).with_body(Emitter::build(|e| {
            store_weighted(e, 1, &fields3, &seen);
        })),
    );
    calc.add_method(
        Method::public_static("GetSeen", MethodSig::new_static(TypeSig::FLOAT64, vec![]))
            .with_body(Emitter::build(|e| {
                e.ldsfld(seen.clone()).ret();
            })),
    );
    calc.add_method(
        Method::public_static("Throw", MethodSig::new_static(TypeSig::INT64, vec![])).with_body(
            Emitter::build(|e| {
                e.ldnull().op(OpCode::Throw);
            }),
        ),
    );
    module.write().unwrap()
}

fn shapes_runtime() -> Option<&'static Runtime> {
    static RUNTIME: OnceLock<Option<Runtime>> = OnceLock::new();
    RUNTIME
        .get_or_init(|| {
            hao_runtime::find_dotnet_root()?;
            let runtime = Runtime::coreclr().unwrap();
            runtime
                .load_assembly_bytes(ASSEMBLY, &shapes_assembly())
                .unwrap();
            Some(runtime)
        })
        .as_ref()
}

macro_rules! binding {
    ($name:literal, $params:literal) => {{
        static BINDING: Binding = unsafe { Binding::new(ASSEMBLY, TYPE, $name, $params) };
        &BINDING
    }};
}

#[test]
fn every_call_shape_round_trips_through_the_invoke_helpers() {
    let Some(rt) = shapes_runtime() else {
        eprintln!("skipping: .NET is not installed");
        return;
    };
    assert_eq!(binding!("Add", 2).call2(rt, 40, 2).unwrap(), 42);
    assert_eq!(binding!("GetF64", 2).call_f64(rt, &[1, 2]).unwrap(), 3.5);
    assert_eq!(binding!("GetF32", 0).call_f32(rt, 0).unwrap(), 1.5);
    assert_eq!(
        binding!("GetVec2", 0).call_vector2(rt, 0).unwrap(),
        Vector2::new(1.5, -2.25)
    );
    assert_eq!(
        binding!("GetVec3", 0).call_vector3(rt, 0).unwrap(),
        Vector3::new(1.5, -2.25, 3.125)
    );
    assert_eq!(
        binding!("GetVec4", 1).call_f32x4(rt, &[7]).unwrap(),
        [7.0, 8.0, 9.0, 10.0]
    );

    let seen = binding!("GetSeen", 0);
    binding!("SetF32", 1).call_with_f32(rt, 0, 0.75).unwrap();
    assert_eq!(seen.call_f64(rt, &[]).unwrap(), 0.75);
    binding!("SetF64", 1).call_with_f64(rt, 0, -1.25).unwrap();
    assert_eq!(seen.call_f64(rt, &[]).unwrap(), -1.25);
    binding!("SetVec2", 1)
        .call_with_vector2(rt, 0, Vector2::new(4.0, 5.0))
        .unwrap();
    assert_eq!(seen.call_f64(rt, &[]).unwrap(), 45.0);
    binding!("SetVec3", 1)
        .call_with_vector3(rt, 0, Vector3::new(1.0, 2.0, 3.0))
        .unwrap();
    assert_eq!(seen.call_f64(rt, &[]).unwrap(), 123.0);
}

#[test]
fn a_managed_exception_comes_back_as_an_error() {
    let Some(rt) = shapes_runtime() else {
        eprintln!("skipping: .NET is not installed");
        return;
    };
    match binding!("Throw", 0).call0(rt) {
        Err(Error::Managed { type_name, message }) => {
            assert_eq!(type_name, "System.NullReferenceException");
            assert!(!message.is_empty());
        }
        other => panic!("expected a managed exception, got {other:?}"),
    }
}
