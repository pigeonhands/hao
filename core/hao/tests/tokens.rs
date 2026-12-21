//! Metadata tokens of a loaded image: `Entry::token` names the row an entry
//! was loaded from, and `Module::lookup_token` maps a token back to it.

use hao::dotnet::md::MDToken;
use hao::prelude::{well_known::ConsoleMethod, *};

/// A module with a type, a field, two methods and a call to the BCL, written
/// and loaded back.
fn loaded() -> Module {
    let mut module = Module::new("Tokens", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let write_line = module
        .import_well_known_method(ConsoleMethod::WriteLineStr)
        .unwrap();
    let program = module.add_static_class("Tokens", "Program").unwrap();
    program.add_field(Field::new(
        FieldFlags::Public | FieldFlags::Static,
        "Count",
        FieldSig::new(TypeSig::INT32),
    ));
    for name in ["First", "Second"] {
        program.add_method(
            Method::public_static(name, MethodSig::new_static(TypeSig::VOID, vec![])).with_body(
                Emitter::build(|e| {
                    e.ldstr(name).call(write_line.clone()).ret();
                }),
            ),
        );
    }
    Module::from_bytes(&module.write().unwrap()).unwrap()
}

#[test]
fn loaded_entries_round_trip_through_their_tokens() {
    let module = loaded();
    let program = module.find_type(("Tokens", "Program")).unwrap();
    let token = program.token().unwrap();
    assert_eq!(token.table(), MDToken::TYPE_DEF);
    assert_eq!(
        module.lookup_token(token.raw()),
        Some(MemberToken::TypeDef(program.clone()))
    );

    let methods = program.get().methods.clone();
    assert_eq!(methods.len(), 2);
    for method in &methods {
        let token = method.token().unwrap();
        assert_eq!(token.table(), MDToken::METHOD_DEF);
        assert_eq!(
            module.lookup_token(token.raw()),
            Some(MemberToken::Method(method.clone()))
        );
    }
    let field = program.get().fields[0].clone();
    assert_eq!(
        module.lookup_token(field.token().unwrap().raw()),
        Some(MemberToken::Field(field))
    );

    // The call operand in a body is a MemberRef row of the image.
    let body = methods[0].get().body.clone().unwrap();
    let callee = body
        .instructions
        .iter()
        .find_map(|i| i.callee().cloned())
        .unwrap();
    let MemberToken::MemberRef(reference) = &callee else {
        panic!("a member reference, got {callee:?}");
    };
    assert_eq!(
        module.lookup_token(reference.token().unwrap().raw()),
        Some(callee.clone())
    );
}

#[test]
fn lookup_follows_the_rows_as_loaded() {
    let module = loaded();
    let program = module.find_type(("Tokens", "Program")).unwrap();
    let first = program.get().methods[0].clone();
    let token = first.token().unwrap();

    // Renaming or renumbering the entry doesn't change the row it came from.
    first.get_mut().name = "Renamed".into();
    first.set_rid(900);
    assert_eq!(
        module.lookup_token(token.raw()),
        Some(MemberToken::Method(first.clone()))
    );
    assert_eq!(first.token(), Some(MDToken::new(MDToken::METHOD_DEF, 900)));

    // Rows the image doesn't have, null tokens and other tables.
    assert_eq!(
        module.lookup_token(MDToken::new(MDToken::METHOD_DEF, 900).raw()),
        None
    );
    assert_eq!(
        module.lookup_token(MDToken::new(MDToken::METHOD_DEF, 0).raw()),
        None
    );
    assert_eq!(
        module.lookup_token(MDToken::new(MDToken::PARAM, 1).raw()),
        None
    );
    assert_eq!(module.lookup_token(0x7000_0001), None);

    // A module built in memory has no image rows.
    let fresh = Module::new("Fresh", ModuleKind::Dll, TargetRuntime::NetCore(9));
    assert_eq!(fresh.lookup_token(token.raw()), None);
}

#[test]
fn a_removed_entry_is_not_found() {
    let module = loaded();
    let program = module.find_type(("Tokens", "Program")).unwrap();
    let second = program.get_mut().methods.pop().unwrap();
    let token = second.token().unwrap();
    assert!(module.lookup_token(token.raw()).is_some());
    drop(second);
    assert_eq!(module.lookup_token(token.raw()), None);
}
