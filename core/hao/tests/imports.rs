//! Importing types and members into a module: reuse of existing rows, exact
//! name matching, and references that lead back to the importing module.

use hao::prelude::{well_known::SystemType, *};

#[test]
fn type_and_method_specs_are_reused() {
    let mut module = Module::new("Specs", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let list = module
        .corlib_type(("System.Collections.Generic", "List`1"))
        .unwrap();
    let first = module.import_generic_instance(list.clone(), vec![TypeSig::INT32]);
    let second = module.import_generic_instance(list.clone(), vec![TypeSig::INT32]);
    assert_eq!(first, second);
    assert_eq!(module.type_specs.len(), 1);

    // A member of the instance is reused too, as its parent is now the same row.
    let add = MethodSig::new_instance(TypeSig::VOID, vec![TypeSig::Var(0)]);
    let a = module.import_method_on(&first, "Add", add.clone()).unwrap();
    let b = module.import_method_on(&second, "Add", add).unwrap();
    assert_eq!(a, b);

    let array = module.corlib_type(("System", "Array")).unwrap();
    let mut empty = MethodSig::new_static(TypeSig::sz_array(TypeSig::MVar(0)), vec![]);
    empty.generic_param_count = 1;
    let empty = module.import_method_on(&array, "Empty", empty).unwrap();
    let x = module
        .import_method_spec(empty.clone(), vec![TypeSig::STRING])
        .unwrap();
    let y = module
        .import_method_spec(empty, vec![TypeSig::STRING])
        .unwrap();
    assert_eq!(x, y);
    assert_eq!(module.method_specs.len(), 1);

    // Importing the same foreign type spec twice also reuses the row.
    let mut dest = Module::new("Dest", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let one = dest.import_foreign_type(&first, &module).unwrap();
    let two = dest.import_foreign_type(&first, &module).unwrap();
    assert_eq!(one, two);
    assert_eq!(dest.type_specs.len(), 1);
}

#[test]
fn import_type_matches_namespace_and_name_exactly() {
    let mut module = Module::new("Names", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let object = module.corlib_type(SystemType::Object).unwrap();
    // A namespace and a name that both contain dots, as obfuscators emit.
    let dotted = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "A.B",
        "C.D",
        Some(object),
    ));
    assert_eq!(
        module.import_type(("A.B", "C.D")).unwrap(),
        TypeDefOrRef::TypeDef(dotted)
    );
}

#[test]
fn import_type_does_not_reuse_a_nested_reference_for_a_top_level_name() {
    let mut module = Module::new("Scope", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let list = module
        .corlib_type(("System.Collections.Generic", "List`1"))
        .unwrap();
    let TypeDefOrRef::TypeRef(list) = list else {
        panic!("expected a type ref");
    };
    let enumerator = Entry::new(TypeRef {
        scope: Some(ResolutionScope::TypeRef(list)),
        name: "Enumerator".into(),
        ..Default::default()
    });
    module.type_refs.push(enumerator.clone());

    // `("", "Enumerator")` names a top-level type, not List<T>.Enumerator.
    match module.import_type(("", "Enumerator")) {
        Ok(TypeDefOrRef::TypeRef(found)) => assert!(!found.ptr_eq(&enumerator)),
        Ok(other) => panic!("unexpected {other:?}"),
        Err(_) => {}
    }
}

#[test]
fn importing_a_reference_back_to_this_module_uses_the_definition() {
    let mut app = Module::new("App", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let object = app.corlib_type(SystemType::Object).unwrap();
    let thing = app.add_type(TypeDef::new(
        TypeAttributes::Public,
        "App",
        "Thing",
        Some(object.clone()),
    ));
    let part = thing.add_nested_type(TypeDef::new(
        TypeAttributes::NestedPublic,
        "",
        "Part",
        Some(object),
    ));

    // A plugin referencing the application's types.
    let mut plugin = Module::new("Plugin", ModuleKind::Dll, TargetRuntime::NetCore(9));
    plugin.add_reference_to(&app).unwrap();
    let thing_ref = plugin.import_type_from("App", ("App", "Thing")).unwrap();
    let TypeDefOrRef::TypeRef(thing_entry) = &thing_ref else {
        panic!("expected a type ref");
    };
    let part_ref = TypeDefOrRef::TypeRef(Entry::new(TypeRef {
        scope: Some(ResolutionScope::TypeRef(thing_entry.clone())),
        name: "Part".into(),
        ..Default::default()
    }));
    let list = plugin
        .corlib_type(("System.Collections.Generic", "List`1"))
        .unwrap();
    let list_of_thing =
        plugin.import_generic_instance(list, vec![TypeSig::Class(thing_ref.clone())]);

    assert_eq!(
        app.import_foreign_type(&thing_ref, &plugin).unwrap(),
        TypeDefOrRef::TypeDef(thing.clone())
    );
    assert_eq!(
        app.import_foreign_type(&part_ref, &plugin).unwrap(),
        TypeDefOrRef::TypeDef(part)
    );
    let TypeDefOrRef::TypeSpec(spec) = app.import_foreign_type(&list_of_thing, &plugin).unwrap()
    else {
        panic!("expected a type spec");
    };
    let TypeSig::GenericInst { args, .. } = &spec.get().signature else {
        panic!("expected a generic instance");
    };
    assert_eq!(args[0], TypeSig::Class(TypeDefOrRef::TypeDef(thing)));

    assert!(
        app.find_assembly_ref("App").is_none(),
        "no reference from App to itself"
    );
}
