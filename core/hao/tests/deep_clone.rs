//! Copying a type and adding types keep every member owned by one type.

use hao::dotnet::entries::Property;
use hao::dotnet::signature::PropertySig;
use hao::prelude::{well_known::SystemType, *};

fn original(module: &mut Module) -> Entry<TypeDef> {
    let object = module.corlib_type(SystemType::Object).unwrap();
    let ty = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "NS",
        "Original",
        Some(object.clone()),
    ));
    ty.add_field(Field::public_static(
        "Count",
        FieldSig { ty: TypeSig::INT32 },
    ));
    let getter = ty.add_method(
        Method::public_static("get_Value", MethodSig::new_static(TypeSig::INT32, vec![]))
            .with_body(Emitter::build(|e| {
                e.ldc_i4(1).ret();
            })),
    );
    let mut property = Property::new(
        PropertyFlags::empty(),
        "Value",
        PropertySig {
            has_this: false,
            ty: TypeSig::INT32,
            params: Vec::new(),
        },
    );
    property.getter = Some(getter);
    ty.add_property(property);
    let inner = ty.add_nested_type(TypeDef::new(
        TypeAttributes::NestedPublic,
        "",
        "Inner",
        Some(object),
    ));
    inner.add_field(Field::public_static(
        "Depth",
        FieldSig { ty: TypeSig::INT32 },
    ));
    ty
}

#[test]
fn a_deep_clone_owns_fresh_members_and_writes_beside_the_original() {
    let mut module = Module::new("Clone", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let original = original(&mut module);
    let mut copy = original.get().deep_clone();
    copy.name = "Copy".into();
    let copy = module.add_type(copy);

    let (original_type, copy_type) = (original.get(), copy.get());
    assert_ne!(original_type.fields[0], copy_type.fields[0]);
    assert_ne!(original_type.methods[0], copy_type.methods[0]);
    assert_ne!(original_type.nested_types[0], copy_type.nested_types[0]);
    // Links inside the copy point at the copy's own members.
    assert_eq!(
        copy_type.properties[0].get().getter,
        Some(copy_type.methods[0].clone())
    );
    let declaring = |field: &Entry<Field>| field.get().declaring_type.upgrade();
    assert_eq!(declaring(&copy_type.fields[0]), Some(copy.clone()));
    assert_eq!(declaring(&original_type.fields[0]), Some(original.clone()));
    let copy_inner = copy_type.nested_types[0].clone();
    assert_eq!(
        copy_inner.get().declaring_type.upgrade(),
        Some(copy.clone())
    );
    assert_eq!(
        declaring(&copy_inner.get().fields[0]),
        Some(copy_inner.clone())
    );
    drop((original_type, copy_type));

    let reloaded = Module::from_bytes(&module.write().unwrap()).unwrap();
    for name in ["NS.Original", "NS.Copy"] {
        let ty = reloaded.find_type_by_full_name(name).unwrap();
        assert!(ty.get().properties[0].get().getter.is_some(), "{name}");
        assert!(ty.find_nested_type_path(["Inner"]).is_some(), "{name}");
    }
}

#[test]
fn a_plain_clone_shares_its_members_so_writing_both_fails() {
    let mut module = Module::new("Shallow", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let original = original(&mut module);
    let mut copy = original.get().clone();
    copy.name = "Copy".into();
    module.types.push(Entry::new(copy));
    assert!(module.write().is_err());
}

#[test]
fn adding_a_type_makes_it_the_declaring_type_of_its_members() {
    let mut module = Module::new("Adopt", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let mut ty = TypeDef::new(TypeAttributes::Public, "NS", "Built", None);
    let field = Entry::new(Field::public_static("F", FieldSig { ty: TypeSig::INT32 }));
    let method = Entry::new(Method::public_static(
        "M",
        MethodSig::new_static(TypeSig::VOID, vec![]),
    ));
    let nested = Entry::new(TypeDef::new(TypeAttributes::NestedPublic, "", "N", None));
    ty.fields.push(field.clone());
    ty.methods.push(method.clone());
    ty.nested_types.push(nested.clone());

    let ty = module.add_type(ty);
    assert_eq!(field.get().declaring_type.upgrade(), Some(ty.clone()));
    assert_eq!(method.get().declaring_type.upgrade(), Some(ty.clone()));
    assert_eq!(nested.get().declaring_type.upgrade(), Some(ty.clone()));

    let mut inner = TypeDef::new(TypeAttributes::NestedPublic, "", "Inner", None);
    let inner_field = Entry::new(Field::public_static("G", FieldSig { ty: TypeSig::INT32 }));
    inner.fields.push(inner_field.clone());
    let inner = ty.add_nested_type(inner);
    assert_eq!(inner_field.get().declaring_type.upgrade(), Some(inner));
}
