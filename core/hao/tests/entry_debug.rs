//! `Debug` on an entry must not panic when a *related* entry (its declaring
//! type, its parent reference, ...) is mutably borrowed at the time, e.g. a
//! `dbg!` inside a `with_mut` on the enclosing type.
//!
//! These hold a borrow across the formatting, which only the default
//! (`RefCell`) build lets the same thread observe without blocking.
#![cfg(not(feature = "sync"))]

use hao::prelude::{well_known::SystemType, *};

#[test]
fn debug_survives_a_borrowed_declaring_type() {
    let mut module = Module::new("Dbg", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let object = module.corlib_type(SystemType::Object).unwrap();
    let outer = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "NS",
        "Outer",
        Some(object.clone()),
    ));
    let inner = outer.add_nested_type(TypeDef::new(
        TypeAttributes::NestedPublic,
        "",
        "Inner",
        Some(object),
    ));
    let method = outer.add_method(Method::public_static(
        "Run",
        MethodSig::new_static(TypeSig::VOID, vec![]),
    ));

    let guard = outer.get_mut();
    let method_text = format!("{method:?}");
    let inner_text = format!("{inner:?}");
    drop(guard);
    assert!(method_text.contains("Run"), "{method_text}");
    assert!(inner_text.contains("Inner"), "{inner_text}");
    assert_eq!(format!("{method:?}"), "Method(\"NS.Outer::Run\")");
}

#[test]
fn debug_survives_a_borrowed_parent_reference() {
    let mut module = Module::new("Dbg", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let console = module.corlib_type(("System", "Console")).unwrap();
    let write_line = module
        .import_method_on(
            &console,
            "WriteLine",
            MethodSig::new_static(TypeSig::VOID, vec![]),
        )
        .unwrap();
    let MemberToken::MemberRef(member_ref) = write_line else {
        panic!("expected a member ref");
    };
    let TypeDefOrRef::TypeRef(console_ref) = console else {
        panic!("expected a type ref");
    };
    let nested = Entry::new(TypeRef {
        scope: Some(ResolutionScope::TypeRef(console_ref.clone())),
        name: "Nested".into(),
        ..Default::default()
    });
    let spec = module
        .import_method_spec(
            MemberToken::MemberRef(member_ref.clone()),
            vec![TypeSig::INT32],
        )
        .unwrap();

    let guard = console_ref.get_mut();
    let member_text = format!("{member_ref:?}");
    let nested_text = format!("{nested:?}");
    drop(guard);
    let guard = member_ref.get_mut();
    let spec_text = format!("{spec:?}");
    drop(guard);
    assert!(member_text.contains("WriteLine"), "{member_text}");
    assert!(nested_text.contains("Nested"), "{nested_text}");
    assert!(spec_text.contains("MethodSpec"), "{spec_text}");
}
