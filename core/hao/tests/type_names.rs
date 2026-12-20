//! Type names: reflection-style names in custom attribute blobs, and the
//! display names of constructed types (type specs).

use hao::prelude::{well_known::SystemType, *};

fn library() -> (Module, Entry<TypeDef>, Entry<TypeDef>, Entry<TypeDef>) {
    let mut module = Module::new("Lib", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let object = module.corlib_type(SystemType::Object).unwrap();
    let generic = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "Lib",
        "Box`1",
        Some(object.clone()),
    ));
    let outer = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "Lib",
        "Outer",
        Some(object.clone()),
    ));
    let inner = outer.add_nested_type(TypeDef::new(
        TypeAttributes::NestedPublic,
        "",
        "Inner",
        Some(object.clone()),
    ));
    let odd = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "Lib",
        "Odd,Name+With[Specials]",
        Some(object),
    ));
    (module, generic, inner, odd)
}

#[test]
fn serialized_names_with_generic_arguments_resolve() {
    let (module, generic, inner, _) = library();
    let found = module.resolve_serialized_type(
        "Lib.Box`1[[System.Int32, System.Private.CoreLib, Version=9.0.0.0, Culture=neutral, PublicKeyToken=7cec85d7bea7798e]], Lib, Version=1.0.0.0, Culture=neutral, PublicKeyToken=null",
    );
    assert_eq!(found, Some(generic.clone()));
    let found = module.resolve_serialized_type("Lib.Box`1[System.Int32]");
    assert_eq!(found, Some(generic));
    let found = module.resolve_serialized_type("Lib.Outer+Inner, Lib");
    assert_eq!(found, Some(inner));
}

#[test]
fn serialized_names_with_escapes_resolve() {
    let (module, _, _, odd) = library();
    let found = module.resolve_serialized_type(r"Lib.Odd\,Name\+With\[Specials\], Lib");
    assert_eq!(found, Some(odd));
}

#[test]
fn serialized_names_naming_another_assembly_do_not_match_here() {
    let (module, generic, _, _) = library();
    assert_eq!(
        module.resolve_serialized_type("Lib.Box`1, Lib"),
        Some(generic)
    );
    assert_eq!(module.resolve_serialized_type("Lib.Box`1, Elsewhere"), None);
}

#[test]
fn generic_attributes_match_by_their_generic_type() {
    let mut module = Module::new("Gen", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let attribute_base = module.corlib_type(SystemType::Attribute).unwrap();
    let object = module.corlib_type(SystemType::Object).unwrap();
    let marker = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "Gen",
        "MarkAttribute`1",
        Some(attribute_base),
    ));
    marker.add_generic_param(GenericParam::new(0, "T"));
    let instance =
        module.import_generic_instance(TypeDefOrRef::TypeDef(marker), vec![TypeSig::INT32]);
    let ctor = module
        .import_method_on(
            &instance,
            ".ctor",
            MethodSig::new_instance(TypeSig::VOID, vec![]),
        )
        .unwrap();
    let ctor = CustomAttributeCtor::try_from(ctor).unwrap();

    // `[Mark<int>] class Target`.
    let target =
        TypeDef::new(TypeAttributes::Public, "Gen", "Target", Some(object)).with_attribute(ctor);
    assert!(target.has_attribute(("Gen", "MarkAttribute`1")));
    assert_eq!(
        target.custom_attributes[0].type_name(),
        "Gen.MarkAttribute`1<System.Int32>"
    );
    assert_eq!(instance.full_name(), "Gen.MarkAttribute`1<System.Int32>");
    assert_eq!(instance.name(), "MarkAttribute`1<System.Int32>");
    assert_eq!(instance.namespace(), "Gen");

    let array = TypeDefOrRef::TypeSpec(Entry::new(TypeSpec {
        signature: TypeSig::sz_array(TypeSig::ByRef(Box::new(TypeSig::MVar(0)))),
        custom_attributes: vec![],
    }));
    assert_eq!(array.full_name(), "!!0&[]");
}

#[test]
fn type_refs_scoped_to_this_module_resolve_through_it() {
    let (module, generic, inner, _) = library();
    let own_scope = ResolutionScope::Module(module.module.clone());
    let generic_ref = Entry::new(TypeRef::new(own_scope.clone(), "Lib", "Box`1"));
    let outer_ref = Entry::new(TypeRef::new(own_scope, "Lib", "Outer"));
    let inner_ref = TypeRef {
        scope: Some(ResolutionScope::TypeRef(outer_ref)),
        name: "Inner".into(),
        ..Default::default()
    };
    assert_eq!(module.resolve_type_ref(&generic_ref.get()), Some(generic));
    assert_eq!(module.resolve_type_ref(&inner_ref), Some(inner));
    let missing = TypeRef::new(
        ResolutionScope::Module(module.module.clone()),
        "Lib",
        "Missing",
    );
    assert_eq!(module.resolve_type_ref(&missing), None);
}
