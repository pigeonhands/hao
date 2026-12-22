use std::ffi::c_void;

use native::abi::{CallPlan, Flavor, Loc, RetPlan};
use native::{CallConv, Signature, Struct, Type};

use crate::dotnet::entries::well_known::SystemType;
use crate::dotnet::entries::{ClassLayout, Field, Method, TypeDef, TypeDefOrRef};
use crate::dotnet::md::streams::tables_stream::{FieldFlags, MethodFlags, TypeAttributes};
use crate::dotnet::signature::{CallingConvention, FieldSig, MethodSig, SignatureFlags, TypeSig};
use crate::error::HaoError;
use crate::prelude::*;

fn module() -> Module {
    Module::new("Game", ModuleKind::Dll, TargetRuntime::NetCore(9))
}

/// A value type named `name` with instance fields of `fields`' types, and
/// `flags` (its layout).
fn value_type(
    module: &mut Module,
    name: &str,
    flags: TypeAttributes,
    fields: &[TypeSig],
) -> Entry<TypeDef> {
    let base = module.corlib_type(SystemType::ValueType).unwrap();
    let ty = module.add_type(TypeDef::new(
        TypeAttributes::Public | flags,
        "Game",
        name,
        Some(base),
    ));
    for (i, field) in fields.iter().enumerate() {
        TypeDef::add_field(
            &ty,
            Field::new(
                FieldFlags::Public,
                format!("f{i}"),
                FieldSig::new(field.clone()),
            ),
        );
    }
    ty
}

fn sequential(module: &mut Module, name: &str, fields: &[TypeSig]) -> Entry<TypeDef> {
    value_type(module, name, TypeAttributes::SequentialLayout, fields)
}

fn by_value(ty: &Entry<TypeDef>) -> TypeSig {
    TypeSig::ValueType(TypeDefOrRef::TypeDef(ty.clone()))
}

fn static_method(ret: TypeSig, params: Vec<TypeSig>) -> Method {
    Method::new(
        MethodFlags::Static,
        "Method",
        MethodSig::new_static(ret, params),
    )
}

fn instance_method(ret: TypeSig, params: Vec<TypeSig>) -> Method {
    let mut signature = MethodSig::new_static(ret, params);
    signature.flags |= SignatureFlags::HAS_THIS;
    Method::new(MethodFlags::Public, "Method", signature)
}

fn floats(count: usize) -> Type {
    Struct::builder()
        .fields(std::iter::repeat_n(Type::F32, count))
        .build()
        .into()
}

/// The reason `result` failed with, which must be [`HaoError::NotNative`].
fn refusal(result: crate::error::Result<impl std::fmt::Debug>) -> String {
    match result {
        Err(HaoError::NotNative { type_name, reason }) => format!("{type_name}: {reason}"),
        other => panic!("expected NotNative, got {other:?}"),
    }
}

#[test]
fn primitives_references_and_this() {
    let method = instance_method(
        TypeSig::Primitive(crate::dotnet::signature::PrimitiveType::Char),
        vec![
            TypeSig::BOOL,
            TypeSig::Primitive(crate::dotnet::signature::PrimitiveType::I),
            TypeSig::STRING,
            TypeSig::SzArray(Box::new(TypeSig::INT32)),
            TypeSig::ByRef(Box::new(TypeSig::FLOAT64)),
            TypeSig::FLOAT64,
        ],
    );
    let signature = method.native_signature().unwrap();
    assert_eq!(
        signature.args(),
        [
            Type::Pointer,
            Type::U8,
            Type::isize(),
            Type::Pointer,
            Type::Pointer,
            Type::Pointer,
            Type::F64,
        ]
    );
    assert_eq!(signature.ret(), &Type::U16);
}

#[test]
fn an_enum_is_its_underlying_integer() {
    let mut module = module();
    let base = module.corlib_type(SystemType::Enum).unwrap();
    let flags = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Sealed,
        "Game",
        "Flags",
        Some(base),
    ));
    TypeDef::add_field(
        &flags,
        Field::new(
            FieldFlags::Public | FieldFlags::SpecialName | FieldFlags::RTSpecialName,
            "value__",
            FieldSig::new(TypeSig::Primitive(
                crate::dotnet::signature::PrimitiveType::U2,
            )),
        ),
    );
    let signature = static_method(TypeSig::VOID, vec![by_value(&flags)])
        .native_signature()
        .unwrap();
    assert_eq!(signature.args(), [Type::U16]);
}

#[test]
fn structs_nest_and_take_their_type_arguments() {
    let mut module = module();
    // struct Pair<T> { T first; T second; }, and struct Line { Pair<float> ends; int width; }
    let pair = sequential(&mut module, "Pair`1", &[TypeSig::Var(0), TypeSig::Var(0)]);
    let pair_of_floats = TypeSig::GenericInst {
        generic: Box::new(by_value(&pair)),
        args: vec![TypeSig::FLOAT32],
    };
    let line = sequential(
        &mut module,
        "Line",
        &[pair_of_floats.clone(), TypeSig::INT32],
    );
    let signature = static_method(by_value(&line), vec![pair_of_floats])
        .native_signature()
        .unwrap();
    assert_eq!(signature.args(), [floats(2)]);
    assert_eq!(
        signature.ret(),
        &Type::from(Struct::builder().field(floats(2)).field(Type::I32).build())
    );
}

#[test]
fn pack_one_is_a_packed_struct() {
    let mut module = module();
    let packed = sequential(&mut module, "Packed", &[TypeSig::BOOL, TypeSig::INT32]);
    packed.get_mut().class_layout = Some(ClassLayout {
        packing_size: 1,
        class_size: 0,
    });
    let signature = static_method(TypeSig::VOID, vec![by_value(&packed)])
        .native_signature()
        .unwrap();
    let expected = Struct::builder()
        .fields([Type::U8, Type::I32])
        .packed()
        .build();
    assert_eq!(signature.args(), [Type::from(expected)]);
}

#[test]
fn an_explicit_layout_at_the_c_offsets_is_a_struct() {
    let mut module = module();
    let explicit = value_type(
        &mut module,
        "Explicit",
        TypeAttributes::ExplicitLayout,
        &[TypeSig::INT32, TypeSig::FLOAT32],
    );
    for (field, offset) in explicit.get().fields.iter().zip([0, 4]) {
        field.get_mut().offset = Some(offset);
    }
    let signature = static_method(TypeSig::VOID, vec![by_value(&explicit)])
        .native_signature()
        .unwrap();
    let expected = Struct::builder().fields([Type::I32, Type::F32]).build();
    assert_eq!(signature.args(), [Type::from(expected)]);
}

#[test]
fn layouts_c_cant_express_are_refused() {
    let mut module = module();

    let union = value_type(
        &mut module,
        "Union",
        TypeAttributes::ExplicitLayout,
        &[TypeSig::INT32, TypeSig::FLOAT32],
    );
    for field in &union.get().fields {
        field.get_mut().offset = Some(0);
    }
    let why = refusal(static_method(TypeSig::VOID, vec![by_value(&union)]).native_signature());
    assert!(
        why.starts_with("Game.Union: its explicit field offsets"),
        "{why}"
    );

    let auto = value_type(
        &mut module,
        "Auto",
        TypeAttributes::AutoLayout,
        &[TypeSig::INT32, TypeSig::INT64],
    );
    let why = refusal(static_method(TypeSig::VOID, vec![by_value(&auto)]).native_signature());
    assert!(why.contains("auto-layout"), "{why}");

    let sized = sequential(&mut module, "Sized", &[TypeSig::INT32]);
    sized.get_mut().class_layout = Some(ClassLayout {
        packing_size: 0,
        class_size: 16,
    });
    let why = refusal(static_method(TypeSig::VOID, vec![by_value(&sized)]).native_signature());
    assert!(why.contains("`Size = 16`"), "{why}");
}

#[test]
fn a_struct_holding_a_reference_among_other_fields_is_refused() {
    let mut module = module();
    // All pointer-sized: the runtime's order changes nothing about passing it.
    let handle = sequential(&mut module, "Handle", &[TypeSig::STRING, TypeSig::INT64]);
    let signature = static_method(TypeSig::VOID, vec![by_value(&handle)])
        .native_signature()
        .unwrap();
    let expected = Struct::builder().fields([Type::Pointer, Type::I64]).build();
    assert_eq!(signature.args(), [Type::from(expected)]);

    let named = sequential(&mut module, "Named", &[TypeSig::STRING, TypeSig::FLOAT32]);
    let why = refusal(static_method(TypeSig::VOID, vec![by_value(&named)]).native_signature());
    assert!(why.contains("object reference"), "{why}");

    // A reference in a nested struct counts too.
    let outer = sequential(&mut module, "Outer", &[by_value(&named), TypeSig::FLOAT32]);
    let why = refusal(static_method(TypeSig::VOID, vec![by_value(&outer)]).native_signature());
    assert!(why.contains("object reference"), "{why}");
}

#[test]
fn shared_generic_code_is_refused() {
    let why = refusal(static_method(TypeSig::VOID, vec![TypeSig::MVar(0)]).native_signature());
    assert!(why.contains("method type parameter"), "{why}");

    let why = refusal(static_method(TypeSig::Var(0), vec![]).native_signature());
    assert!(why.contains("type parameter"), "{why}");

    let mut generic = static_method(TypeSig::VOID, vec![]);
    generic.signature.flags |= SignatureFlags::GENERIC;
    generic.signature.generic_param_count = 1;
    let why = refusal(generic.native_signature());
    assert!(why.starts_with("Method: a generic method"), "{why}");
}

/// `struct Big { long a, b, c; }`: returned through a hidden pointer under
/// every convention.
fn big(module: &mut Module) -> Entry<TypeDef> {
    sequential(
        module,
        "Big",
        &[TypeSig::INT64, TypeSig::INT64, TypeSig::INT64],
    )
}

/// A function pointer's signature with the unmanaged `thiscall` convention:
/// `this` is its first parameter.
fn unmanaged_thiscall(ret: TypeSig, params: Vec<TypeSig>) -> MethodSig {
    let mut signature = MethodSig::new_static(ret, params);
    signature.calling_convention = CallingConvention::ThisCall;
    signature
}

fn first_location(plan: &CallPlan, argument: usize) -> Loc {
    plan.args[argument].pieces()[0].loc
}

#[test]
fn a_static_method_takes_the_hidden_return_pointer_first() {
    let mut module = module();
    let big = big(&mut module);
    let signature: Signature = static_method(by_value(&big), vec![TypeSig::INT32])
        .native_signature()
        .unwrap();
    assert_eq!(signature.args(), [Type::I32]);
    assert!(!signature.this_before_hidden_return());
}

#[test]
#[cfg(target_arch = "x86_64")]
fn an_instance_method_takes_this_before_the_hidden_return_pointer() {
    let mut module = module();
    let big = big(&mut module);
    let signature = instance_method(by_value(&big), vec![TypeSig::INT32])
        .native_signature()
        .unwrap();
    assert_eq!(signature.args(), [Type::Pointer, Type::I32]);
    assert!(signature.this_before_hidden_return());

    // `this`, the pointer, then the argument: the first three integer
    // registers of either 64-bit convention.
    let plan = CallPlan::new(&signature, Flavor::host());
    assert_eq!(first_location(&plan, 0), Loc::Gpr(0));
    assert_eq!(plan.ret, RetPlan::Indirect { loc: Loc::Gpr(1) });
    assert_eq!(first_location(&plan, 1), Loc::Gpr(2));

    // A value that comes back in a register is placed as it is without `this`.
    let small = sequential(&mut module, "Small", &[TypeSig::INT32, TypeSig::INT32]);
    let signature = instance_method(by_value(&small), vec![TypeSig::INT32])
        .native_signature()
        .unwrap();
    let plan = CallPlan::new(&signature, Flavor::host());
    assert!(matches!(plan.ret, RetPlan::Regs(_)), "{:?}", plan.ret);
    assert_eq!(first_location(&plan, 1), Loc::Gpr(1));
}

#[test]
fn an_explicit_this_goes_before_the_hidden_return_pointer() {
    let mut module = module();
    let big = big(&mut module);
    let mut signature = MethodSig::new_static(by_value(&big), vec![TypeSig::OBJECT]);
    signature.flags |= SignatureFlags::HAS_THIS | SignatureFlags::EXPLICIT_THIS;
    let signature = signature.native_signature().unwrap();
    assert_eq!(signature.args(), [Type::Pointer]);
    assert!(signature.this_before_hidden_return());
}

#[repr(C)]
#[derive(Debug, Default, PartialEq)]
struct BigValue {
    a: i64,
    b: i64,
    c: i64,
}

/// What a compiler makes of an instance method `Big Scale(long factor)` on
/// an object holding one `long`: `this`, the pointer the result is written
/// through, then the argument.
#[cfg(target_arch = "x86_64")]
extern "C" fn scale(this: *const i64, result: *mut BigValue, factor: i64) -> *mut BigValue {
    let held = unsafe { *this };
    unsafe {
        result.write(BigValue {
            a: held,
            b: held * factor,
            c: factor,
        })
    };
    result
}

#[test]
#[cfg(target_arch = "x86_64")]
fn an_instance_method_returning_a_struct_through_memory_is_called() {
    let mut module = module();
    let big = big(&mut module);
    let signature = instance_method(by_value(&big), vec![TypeSig::INT64])
        .native_signature()
        .unwrap();
    let function = unsafe { native::Function::builder_at(scale as *const c_void) }
        .signature(signature)
        .build()
        .unwrap();

    let held = 7i64;
    let (this, factor) = (&raw const held, 6i64);
    let mut result = BigValue::default();
    let arguments = [(&raw const this).cast(), (&raw const factor).cast()];
    unsafe { function.call_raw(&arguments, (&raw mut result).cast()) }.unwrap();
    assert_eq!(result, BigValue { a: 7, b: 42, c: 6 });
}

#[test]
fn an_unmanaged_thiscall_is_a_member_function_on_windows() {
    let mut module = module();
    let big = big(&mut module);
    let small = sequential(&mut module, "Small", &[TypeSig::INT32, TypeSig::INT32]);
    let this = TypeSig::Ptr(Box::new(TypeSig::VOID));
    let returning = |ret: &Entry<TypeDef>| {
        unmanaged_thiscall(by_value(ret), vec![this.clone(), TypeSig::INT32])
    };

    // Win64: `this` in rcx, the pointer in rdx.
    let signature = returning(&big)
        .native_signature_for(CallConv::Win64, Flavor::Msvc)
        .unwrap();
    assert!(signature.this_before_hidden_return());
    let plan = CallPlan::new(&signature, Flavor::Msvc);
    assert_eq!(first_location(&plan, 0), Loc::Gpr(0));
    assert_eq!(plan.ret, RetPlan::Indirect { loc: Loc::Gpr(1) });
    assert_eq!(first_location(&plan, 1), Loc::Gpr(2));

    // 32-bit `thiscall`: `this` in ecx, the pointer the first stack argument.
    let signature = returning(&big)
        .native_signature_for(CallConv::Cdecl, Flavor::Msvc)
        .unwrap();
    assert_eq!(signature.conv(), CallConv::Thiscall);
    let plan = CallPlan::new(&signature, Flavor::Msvc);
    assert_eq!(first_location(&plan, 0), Loc::Gpr(0));
    assert_eq!(plan.ret, RetPlan::Indirect { loc: Loc::Stack(0) });
    assert_eq!(first_location(&plan, 1), Loc::Stack(4));

    // A member function returns even a small struct through the pointer,
    // where a native signature returns it in a register.
    for flavor in [Flavor::Msvc, Flavor::Windows] {
        let why = refusal(returning(&small).native_signature_for(CallConv::Win64, flavor));
        assert!(
            why.contains("member function returns every struct"),
            "{why}"
        );
    }
    let scalar = unmanaged_thiscall(TypeSig::INT32, vec![this.clone()]);
    assert!(scalar
        .native_signature_for(CallConv::Win64, Flavor::Msvc)
        .is_ok());
}

#[test]
fn an_unmanaged_thiscall_is_a_c_function_elsewhere() {
    let mut module = module();
    let big = big(&mut module);
    let small = sequential(&mut module, "Small", &[TypeSig::INT32, TypeSig::INT32]);
    let this = TypeSig::Ptr(Box::new(TypeSig::VOID));

    let signature = unmanaged_thiscall(by_value(&big), vec![this.clone()])
        .native_signature_for(CallConv::SysV64, Flavor::Unix)
        .unwrap();
    assert!(!signature.this_before_hidden_return());
    let plan = CallPlan::new(&signature, Flavor::Unix);
    assert_eq!(plan.ret, RetPlan::Indirect { loc: Loc::Gpr(0) });
    assert_eq!(first_location(&plan, 0), Loc::Gpr(1));

    let signature = unmanaged_thiscall(by_value(&small), vec![this])
        .native_signature_for(CallConv::SysV64, Flavor::Unix)
        .unwrap();
    let plan = CallPlan::new(&signature, Flavor::Unix);
    assert!(matches!(plan.ret, RetPlan::Regs(_)), "{:?}", plan.ret);
}
