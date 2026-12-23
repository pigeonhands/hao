//! A type entry built by hand owns its members like one added with
//! `Module::add_type`.

use hao::prelude::{well_known::SystemType, *};

fn counter(nested: Entry<TypeDef>, object: TypeDefOrRef) -> TypeDef {
    let mut ty = TypeDef::new(TypeAttributes::Public, "NS", "Counter", Some(object));
    ty.fields.push(Entry::new(Field::public_static(
        "Count",
        FieldSig { ty: TypeSig::INT32 },
    )));
    ty.methods.push(Entry::new(
        Method::public_static("Get", MethodSig::new_static(TypeSig::INT32, vec![])).with_body(
            Emitter::build(|e| {
                e.ldc_i4(1).ret();
            }),
        ),
    ));
    ty.nested_types.push(nested);
    ty
}

fn inner(object: TypeDefOrRef) -> Entry<TypeDef> {
    Entry::new(TypeDef::new(
        TypeAttributes::NestedPublic,
        "",
        "Inner",
        Some(object),
    ))
}

#[test]
fn adopting_members_matches_adding_the_type() {
    let mut module = Module::new("Adopt", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let object = module.corlib_type(SystemType::Object).unwrap();

    let by_hand = Entry::new(counter(inner(object.clone()), object.clone()));
    // Nothing points back at the type until its members are adopted.
    assert_eq!(by_hand.get().fields[0].get().declaring_type.upgrade(), None);
    by_hand.adopt_members();
    module.types.push(by_hand.clone());

    let mut added = counter(inner(object.clone()), object);
    added.name = "Added".into();
    let added = module.add_type(added);

    for ty in [&by_hand, &added] {
        let def = ty.get();
        assert_eq!(
            def.fields[0].get().declaring_type.upgrade().as_ref(),
            Some(ty)
        );
        assert_eq!(
            def.methods[0].get().declaring_type.upgrade().as_ref(),
            Some(ty)
        );
        assert_eq!(
            def.nested_types[0].get().declaring_type.upgrade().as_ref(),
            Some(ty)
        );
    }

    let reloaded = Module::from_bytes(&module.write().unwrap()).unwrap();
    for name in ["Counter", "Added"] {
        let ty = reloaded.find_type(("NS", name)).unwrap();
        let def = ty.get();
        assert_eq!(def.fields[0].get().name, "Count");
        assert_eq!(def.methods[0].get().name, "Get");
        assert_eq!(def.nested_types[0].get().name, "Inner");
    }
}
