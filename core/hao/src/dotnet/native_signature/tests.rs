use native::{Signature, Struct, Type};

use crate::dotnet::entries::well_known::SystemType;
use crate::dotnet::entries::{ClassLayout, Field, Method, TypeDef, TypeDefOrRef};
use crate::dotnet::md::streams::tables_stream::{FieldFlags, MethodFlags, TypeAttributes};
use crate::dotnet::signature::{FieldSig, MethodSig, SignatureFlags, TypeSig};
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

#[test]
fn a_struct_returned_through_memory_is_refused_only_with_this() {
    let mut module = module();
    let big = sequential(
        &mut module,
        "Big",
        &[TypeSig::INT64, TypeSig::INT64, TypeSig::INT64],
    );
    let ret: Signature = static_method(by_value(&big), vec![TypeSig::INT32])
        .native_signature()
        .unwrap();
    assert_eq!(ret.args(), [Type::I32]);

    let why = refusal(instance_method(by_value(&big), vec![]).native_signature());
    assert!(why.contains("passes `this` first"), "{why}");
}
