//! A TypeSpec whose signature names itself must not send name lookups into
//! unbounded recursion: the reader rejects a TypeSpec in a `class`/`valuetype`
//! slot (ECMA II.23.2.8), and code walking an in-memory cycle stops.

use hao::dotnet::csharp::WriteCSharp;
use hao::prelude::{well_known::SystemType, *};
use hao::TypeRegistry;

/// A TypeSpec whose signature is `class <itself>`.
fn self_referencing_spec() -> Entry<TypeSpec> {
    let spec = Entry::new(TypeSpec {
        signature: TypeSig::OBJECT,
        custom_attributes: Vec::new(),
    });
    spec.get_mut().signature = TypeSig::Class(TypeDefOrRef::TypeSpec(spec.clone()));
    spec
}

/// Breaks the cycle so the test doesn't leak it.
fn release(spec: &Entry<TypeSpec>) {
    spec.get_mut().signature = TypeSig::OBJECT;
}

#[test]
fn a_type_spec_in_a_class_slot_is_rejected_on_load() {
    let mut module = Module::new("Specs", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let object = module.corlib_type(SystemType::Object).unwrap();
    let ty = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "NS",
        "Holder",
        Some(object),
    ));
    let spec = self_referencing_spec();
    module.type_specs.push(spec.clone());
    ty.add_method(
        Method::public_static("M", MethodSig::new_static(TypeSig::VOID, vec![])).with_body(
            Emitter::build(|e| {
                e.ldtoken(MemberToken::TypeSpec(spec.clone())).pop().ret();
            }),
        ),
    );
    let bytes = module.write().unwrap();
    release(&spec);

    let error = Module::from_bytes(&bytes).unwrap_err();
    assert!(
        error.to_string().contains("TypeSpec"),
        "unexpected error: {error}"
    );
}

#[test]
fn registry_lookup_of_a_self_referencing_spec_terminates() {
    let spec = self_referencing_spec();
    assert_eq!(
        SystemType::from_type(&TypeDefOrRef::TypeSpec(spec.clone())),
        None
    );
    release(&spec);
}

#[test]
fn csharp_name_of_a_self_referencing_spec_terminates() {
    let spec = self_referencing_spec();
    let name = TypeDefOrRef::TypeSpec(spec.clone()).to_csharp();
    assert!(!name.is_empty());
    release(&spec);
}
