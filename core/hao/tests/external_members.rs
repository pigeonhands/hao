//! A member reference into another assembly resolves to the member's
//! definition once that assembly is loaded as a dependency.

use hao::dotnet::module::resolver::{AssemblyLoadResult, AssemblyResolver};
use hao::prelude::*;
use hao::sync::Shared;

/// Hands out one in-memory module for the assembly name `Engine`.
#[derive(Debug)]
struct Engine(Shared<Module>);

impl AssemblyResolver for Engine {
    fn load(&mut self, assembly: &AssemblyRef) -> hao::error::Result<AssemblyLoadResult> {
        Ok(if assembly.name == "Engine" {
            AssemblyLoadResult::Loaded(self.0.clone())
        } else {
            AssemblyLoadResult::Ignore
        })
    }
}

#[test]
fn members_of_a_loaded_dependency_resolve_by_name_and_signature() {
    // Engine.dll: class Node { public int Id; int Scale(int); long Scale(long); }
    let mut engine = Module::new("Engine", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let node = engine.add_type(TypeDef::new(TypeAttributes::Public, "Engine", "Node", None));
    let id = node.add_field(Field::new(
        FieldFlags::Public,
        "Id",
        FieldSig::new(TypeSig::INT32),
    ));
    let scale = |ty: TypeSig| {
        Method::new(
            MethodFlags::Public,
            "Scale",
            MethodSig::new_instance(ty.clone(), vec![ty]),
        )
    };
    node.add_method(scale(TypeSig::INT32));
    let scale_long = node.add_method(scale(TypeSig::INT64));

    // Game.dll references Engine's members.
    let mut game = Module::new("Game", ModuleKind::Dll, TargetRuntime::NetCore(9));
    game.add_assembly_ref("Engine");
    let node_ref = game.import_type_from("Engine", "Engine.Node").unwrap();
    let scale_ref = game
        .import_method_on(
            &node_ref,
            "Scale",
            MethodSig::new_instance(TypeSig::INT64, vec![TypeSig::INT64]),
        )
        .unwrap();
    let id_ref = game
        .import_field_on(&node_ref, "Id", FieldSig::new(TypeSig::INT32))
        .unwrap();
    let missing = game
        .import_method_on(
            &node_ref,
            "Scale",
            MethodSig::new_instance(TypeSig::STRING, vec![TypeSig::STRING]),
        )
        .unwrap();

    // Not loaded yet: nothing to find.
    assert_eq!(scale_ref.resolve_external_method(), None);
    assert_eq!(id_ref.resolve_external_field(), None);

    game.load_dependencies(&mut Engine(Shared::new(engine)))
        .unwrap();
    assert_eq!(scale_ref.resolve_external_method(), Some(scale_long));
    assert_eq!(id_ref.resolve_external_field(), Some(id));
    assert_eq!(missing.resolve_external_method(), None);
    // The module's own lookup still doesn't cross assemblies.
    assert_eq!(scale_ref.resolve_method(&game), None);
}

#[test]
fn a_reference_names_its_assembly_and_whether_that_is_the_base_class_library() {
    let mut game = Module::new("Game", ModuleKind::Dll, TargetRuntime::NetCore(9));
    game.add_assembly_ref("Engine");
    let node = game.import_type_from("Engine", "Engine.Node").unwrap();
    let string = game
        .import_well_known_type(hao::prelude::well_known::SystemType::String)
        .unwrap();
    let assembly_of = |ty: &hao::dotnet::entries::TypeDefOrRef| match ty {
        hao::dotnet::entries::TypeDefOrRef::TypeRef(reference) => reference.get().assembly(),
        _ => None,
    };
    let engine = assembly_of(&node).unwrap();
    assert_eq!(engine.get().name, "Engine");
    assert!(!engine.get().is_base_class_library());
    assert!(assembly_of(&string).unwrap().get().is_base_class_library());

    // An assembly the catalog doesn't list, signed with a platform key.
    let json = game.add_assembly_ref((
        "System.Text.Json",
        hao::dotnet::entries::Version {
            major: 9,
            minor: 0,
            build: 0,
            revision: 0,
        },
        &[0xcc, 0x7b, 0x13, 0xff, 0xcd, 0x2d, 0xdd, 0x51][..],
    ));
    assert!(json.get().is_base_class_library());
}

#[test]
fn released_dependencies_are_freed_and_can_be_loaded_again() {
    let mut game = Module::new("Game", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let engine_ref = game.add_assembly_ref("Engine");
    let node_ref = game.import_type_from("Engine", "Engine.Node").unwrap();
    let id_ref = game
        .import_field_on(&node_ref, "Id", FieldSig::new(TypeSig::INT32))
        .unwrap();
    // Two builds of Engine.dll, told apart by the field's own object.
    let build = || {
        let mut engine = Module::new("Engine", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let node = engine.add_type(TypeDef::new(TypeAttributes::Public, "Engine", "Node", None));
        let id = node.add_field(Field::new(
            FieldFlags::Public,
            "Id",
            FieldSig::new(TypeSig::INT32),
        ));
        (Shared::new(engine), id)
    };

    let (first, first_id) = build();
    game.load_dependencies(&mut Engine(first.clone())).unwrap();
    assert_eq!(id_ref.resolve_external_field(), Some(first_id));
    let held = Shared::strong_count(&first);

    game.release_dependencies();
    assert_eq!(Shared::strong_count(&first), held - 1);
    assert!(engine_ref.get().resolved.is_none());
    assert_eq!(id_ref.resolve_external_field(), None);

    let (second, second_id) = build();
    game.load_dependencies(&mut Engine(second)).unwrap();
    assert_eq!(id_ref.resolve_external_field(), Some(second_id));
}
