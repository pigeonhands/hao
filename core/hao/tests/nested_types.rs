//! Nesting is written from the `nested_types` lists the writer walks, and
//! adding or removing a type or member keeps the `declaring_type`
//! back-references in step.

use hao::prelude::{well_known::SystemType, *};

fn module_with_outer() -> (Module, Entry<TypeDef>) {
    let mut module = Module::new("Nesting", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let object = module.corlib_type(SystemType::Object).unwrap();
    let outer = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "NS",
        "Outer",
        Some(object),
    ));
    (module, outer)
}

fn reload(module: &Module) -> Module {
    Module::from_bytes(&module.write().unwrap()).unwrap()
}

fn full_names(module: &Module) -> Vec<String> {
    let mut names: Vec<String> = module
        .all_types()
        .iter()
        .map(|t| t.get().full_name())
        .collect();
    names.sort();
    names
}

#[test]
fn nesting_is_written_from_the_nested_type_lists() {
    let (mut module, outer) = module_with_outer();
    let other = module.add_type(TypeDef::new(TypeAttributes::Public, "NS", "Other", None));
    let inner = outer.add_nested_type(TypeDef::new(
        TypeAttributes::NestedPublic,
        "",
        "Inner",
        None,
    ));
    // Move the nested type by editing the lists directly, leaving its
    // back-reference pointing at the old enclosing type.
    outer.get_mut().nested_types.clear();
    other.get_mut().nested_types.push(inner);

    let loaded = reload(&module);
    assert_eq!(
        full_names(&loaded),
        ["<Module>", "NS.Other", "NS.Other/Inner", "NS.Outer"]
    );
}

#[test]
fn a_type_moved_to_the_top_level_is_written_unnested() {
    let (mut module, outer) = module_with_outer();
    let inner = outer.add_nested_type(TypeDef::new(TypeAttributes::Public, "NS", "Inner", None));
    outer.get_mut().nested_types.clear();
    module.types.push(inner);

    let loaded = reload(&module);
    assert_eq!(full_names(&loaded), ["<Module>", "NS.Inner", "NS.Outer"]);
}

#[test]
fn removing_and_adding_reset_back_references() {
    let (mut module, outer) = module_with_outer();
    let inner = outer.add_nested_type(TypeDef::new(
        TypeAttributes::NestedPublic,
        "",
        "Inner",
        None,
    ));
    assert!(outer.remove_nested_type(&inner));
    assert!(inner.get().declaring_type.upgrade().is_none());

    let copied = inner.get().clone();
    let nested_again = outer.add_nested_type(copied);
    let top_level = module.add_type(nested_again.get().clone());
    assert!(top_level.get().declaring_type.upgrade().is_none());

    let field = outer.add_field(Field::new(
        FieldFlags::Public | FieldFlags::Static,
        "Value",
        FieldSig::new(TypeSig::INT32),
    ));
    let method = outer.add_method(Method::public_static(
        "Run",
        MethodSig::new_static(TypeSig::VOID, vec![]),
    ));
    assert!(outer.remove_field(&field));
    assert!(outer.remove_method(&method));
    assert!(field.get().declaring_type.upgrade().is_none());
    assert!(method.get().declaring_type.upgrade().is_none());
}

#[test]
fn full_name_lookup_tries_every_namespace_boundary() {
    let mut module = Module::new("Dots", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let dotted_name = module.add_type(TypeDef::new(TypeAttributes::Public, "NS", "A.B", None));
    let no_namespace = module.add_type(TypeDef::new(TypeAttributes::Public, "", "X.Y", None));
    let plain = module.add_type(TypeDef::new(TypeAttributes::Public, "NS.Sub", "C", None));
    let inner = plain.add_nested_type(TypeDef::new(
        TypeAttributes::NestedPublic,
        "",
        "In.ner",
        None,
    ));

    let find = |name: &str| module.find_type_by_full_name(name);
    assert_eq!(find("NS.A.B"), Some(dotted_name));
    assert_eq!(find("X.Y"), Some(no_namespace));
    assert_eq!(find("NS.Sub.C"), Some(plain.clone()));
    assert_eq!(find("NS.Sub.C/In.ner"), Some(inner.clone()));
    assert_eq!(find("NS.Sub.C/Missing"), None);
    assert_eq!(find("NS.Missing"), None);

    assert_eq!(plain.get().find_nested_type("In.ner"), Some(inner.clone()));
    assert_eq!(plain.find_nested_type_path(["In.ner"]), Some(inner));
    assert_eq!(
        plain.find_nested_type_path([] as [&str; 0]),
        Some(plain.clone())
    );
}
