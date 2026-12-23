#![cfg(feature = "reflect")]
//! Confirms the `reflect` feature derives `facet::Facet` across every category
//! of reflected type, that the entry handles reflect transparently, and that
//! the bitflags escape hatch still yields flag names.

use bitflags::Flags;
use facet::Facet;
use hao::{
    dotnet::{
        entries::{
            ConstantValue, Entry, Field, Method, ModuleDef, TypeDef, TypeDefOrRef, TypeKind,
            WeakEntry,
        },
        il::{Instruction, OpCode, Operand},
        md::streams::tables_stream::TypeAttributes,
        signature::{ElementType, MethodSig, PrimitiveType, SignatureFlags, TypeSig},
    },
    Module,
};

fn assert_facet<'a, T: Facet<'a>>() {}

#[test]
fn every_category_is_reflected() {
    // The entry-point type.
    assert_facet::<Module>();
    // Struct entries behind shared handles.
    assert_facet::<TypeDef>();
    assert_facet::<Method>();
    assert_facet::<Field>();
    // The handle itself, generic over the entry (reflects through Arc/RwLock).
    assert_facet::<Entry<TypeDef>>();
    assert_facet::<WeakEntry<TypeDef>>();
    // A struct holding `uuid::Uuid` fields (facet's uuid feature).
    assert_facet::<ModuleDef>();
    // Data-carrying enums.
    assert_facet::<TypeDefOrRef>();
    assert_facet::<TypeSig>();
    assert_facet::<Operand>();
    // `#[repr(u8)]` enums shared with strum's FromRepr.
    assert_facet::<PrimitiveType>();
    assert_facet::<ElementType>();
    // Signatures and IL.
    assert_facet::<MethodSig>();
    assert_facet::<Instruction>();
    assert_facet::<OpCode>();
    // Bitflags, registered opaque.
    assert_facet::<TypeAttributes>();
    assert_facet::<SignatureFlags>();
    // Computed views, exposed as explicit reflect roots.
    assert_facet::<ConstantValue>();
    assert_facet::<TypeKind>();
}

#[test]
fn parameter_and_result_types_are_reflected() {
    use hao::dotnet::entries::well_known::{
        BindingFlags, ExceptionConstructor, ExceptionConstructorKind,
    };
    use hao::dotnet::entries::{FieldSpecialName, MemberAccessibility, MethodSpecialName};
    use hao::dotnet::il::{
        BranchTargetStyle, CallKind, ElemKind, InstructionFormat, ManagedLocal, ManagedMethod,
        WrittenIlOffsets,
    };
    use hao::dotnet::module::{ModuleKind, TargetRuntime};

    // What `Module::new` takes.
    assert_facet::<ModuleKind>();
    assert_facet::<TargetRuntime>();
    // Managed-body call descriptions.
    assert_facet::<CallKind>();
    assert_facet::<ElemKind>();
    assert_facet::<ManagedLocal>();
    assert_facet::<ManagedMethod>();
    // Typed readings of flags and names.
    assert_facet::<MemberAccessibility>();
    assert_facet::<MethodSpecialName>();
    assert_facet::<FieldSpecialName>();
    // Body queries.
    assert_facet::<WrittenIlOffsets>();
    assert_facet::<InstructionFormat>();
    assert_facet::<BranchTargetStyle>();
    // Well-known catalog vocabulary.
    assert_facet::<ExceptionConstructor>();
    assert_facet::<ExceptionConstructorKind>();
    assert_facet::<BindingFlags>();

    let names: Vec<_> = hao::reflect::roots()
        .iter()
        .map(|root| root.type_identifier)
        .collect();
    for name in [
        "ModuleKind",
        "TargetRuntime",
        "MemberAccessibility",
        "WrittenIlOffsets",
        "InstructionFormat",
        "ManagedMethod",
    ] {
        assert!(names.contains(&name), "{name} is not a root");
    }
    // An enum with data reflects its variants.
    let facet::Type::User(facet::UserType::Enum(target_runtime)) = TargetRuntime::SHAPE.ty else {
        panic!("TargetRuntime is not reflected as an enum");
    };
    let variants: Vec<_> = target_runtime.variants.iter().map(|v| v.name).collect();
    assert_eq!(
        variants,
        ["NetCore", "NetFramework", "NetCoreImplementation"]
    );
}

#[test]
fn roots_are_exposed() {
    let names: Vec<_> = hao::reflect::roots()
        .iter()
        .map(|r| r.type_identifier)
        .collect();
    assert!(names.contains(&"Module"));
    assert!(names.contains(&"ConstantValue"));
    assert!(names.contains(&"TypeKind"));
}

#[test]
fn bitflags_names_reachable_via_flags_trait() {
    // Opaque in facet, but names come from bitflags' own Flags trait.
    let names: Vec<&str> = TypeAttributes::FLAGS.iter().map(|f| f.name()).collect();
    assert!(names.contains(&"Public"));
}
