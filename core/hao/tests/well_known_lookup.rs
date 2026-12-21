//! Recognizing catalog members from tokens: the member's kind must match, a
//! generic-instance parent names its open type, and custom modifiers don't
//! hide a parameter's type.

use hao::dotnet::entries::well_known::{
    sig_names_type, ConsoleMethod, StringField, SystemType, WellKnownField, WellKnownMethod,
};
use hao::dotnet::signature::MemberRefSig;
use hao::prelude::*;

fn module() -> Module {
    Module::new("Lookup", ModuleKind::Dll, TargetRuntime::NetCore(9))
}

fn member_ref(token: &MemberToken) -> Entry<MemberRef> {
    match token {
        MemberToken::MemberRef(m) => m.clone(),
        other => panic!("expected a member ref, got {other:?}"),
    }
}

fn modified(module: &mut Module, ty: TypeSig) -> TypeSig {
    let modifier = module
        .corlib_type(("System.Runtime.CompilerServices", "IsConst"))
        .unwrap();
    TypeSig::Modified {
        required: false,
        modifier,
        ty: Box::new(ty),
    }
}

#[test]
fn a_field_token_is_never_a_catalog_method() {
    let mut module = module();
    let token = module
        .import_well_known_method(ConsoleMethod::WriteLine)
        .unwrap();
    assert_eq!(
        token.well_known_method(),
        Some(WellKnownMethod::Console(ConsoleMethod::WriteLine))
    );
    // The same parent and name, but a field: `Console::WriteLine` the field.
    member_ref(&token).get_mut().signature = MemberRefSig::Field(FieldSig::new(TypeSig::INT32));
    assert_eq!(token.well_known_method(), None);
}

#[test]
fn a_field_of_a_type_spec_parent_is_recognized() {
    let mut module = module();
    let token = module.import_well_known_field(StringField::Empty).unwrap();
    let reference = member_ref(&token);
    let MemberRefParent::TypeRef(string) = reference.get().parent.clone() else {
        panic!("String.Empty's parent is a TypeRef");
    };
    let spec = Entry::new(TypeSpec {
        signature: TypeSig::Class(TypeDefOrRef::TypeRef(string)),
        custom_attributes: Vec::new(),
    });
    reference.get_mut().parent = MemberRefParent::TypeSpec(spec);
    assert_eq!(
        token.well_known_field(),
        Some(WellKnownField::String(StringField::Empty))
    );
}

#[test]
fn modified_parameters_match_their_catalog_types() {
    let mut module = module();
    let token = module
        .import_well_known_method(ConsoleMethod::WriteLineStr)
        .unwrap();
    let reference = member_ref(&token);
    let string = modified(&mut module, TypeSig::STRING);
    let void = modified(&mut module, TypeSig::VOID);
    {
        let mut reference = reference.get_mut();
        let MemberRefSig::Method(sig) = &mut reference.signature else {
            panic!("a method signature");
        };
        sig.params[0] = string;
        sig.ret = void;
    }
    assert_eq!(
        token.well_known_method(),
        Some(WellKnownMethod::Console(ConsoleMethod::WriteLineStr))
    );
}

#[test]
fn is_well_known_looks_through_modifiers_and_pinned() {
    let mut module = module();
    let object = module.corlib_type(SystemType::Object).unwrap();
    let sig = modified(&mut module, TypeSig::Class(object));
    assert!(sig.is_well_known(SystemType::Object));
    assert!(sig_names_type(&sig, SystemType::Object));
    let sig = modified(&mut module, TypeSig::STRING);
    assert!(sig.is_well_known(SystemType::String));
    assert!(!sig.is_well_known(SystemType::Object));
    let pinned = TypeSig::Pinned(Box::new(TypeSig::VOID));
    assert!(pinned.is_well_known(SystemType::Void));
    // A pointer to a type isn't the type.
    assert!(!TypeSig::ptr(TypeSig::INT32).is_well_known(SystemType::Int32));
}
