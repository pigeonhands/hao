//! Constants built from Rust values survive the writer and the reader.

use hao::prelude::{well_known::SystemType, *};

/// Every kind of constant, with the type of a field that holds it.
fn constants() -> Vec<(&'static str, TypeSig, Constant)> {
    vec![
        ("Bool", TypeSig::BOOL, Constant::new(true)),
        ("Char", TypeSig::CHAR, Constant::char('\u{263A}').unwrap()),
        ("SByte", TypeSig::SBYTE, Constant::new(-2i8)),
        ("Byte", TypeSig::BYTE, Constant::new(250u8)),
        ("Short", TypeSig::INT16, Constant::new(-300i16)),
        ("UShort", TypeSig::UINT16, Constant::new(65000u16)),
        ("Int", TypeSig::INT32, Constant::new(i32::MIN)),
        ("UInt", TypeSig::UINT32, Constant::new(u32::MAX)),
        ("Long", TypeSig::INT64, Constant::new(i64::MIN)),
        ("ULong", TypeSig::UINT64, Constant::new(u64::MAX)),
        ("Float", TypeSig::FLOAT32, Constant::new(1.5f32)),
        ("Double", TypeSig::FLOAT64, Constant::new(-2.25f64)),
        (
            "Text",
            TypeSig::STRING,
            Constant::new("h\u{e9}llo \u{1F600}"),
        ),
        ("Empty", TypeSig::STRING, Constant::new("")),
        (
            "Lone",
            TypeSig::STRING,
            Constant::from_utf16(&[0x61, 0xD800]),
        ),
        ("Nothing", TypeSig::OBJECT, Constant::null()),
    ]
}

#[test]
fn constants_round_trip_on_fields_parameters_and_properties() {
    let mut module = Module::new("Constants", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let object = module.corlib_type(SystemType::Object).unwrap();
    let holder = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
        "Demo",
        "Holder",
        Some(object),
    ));
    let literal = FieldFlags::Public | FieldFlags::Static | FieldFlags::Literal;
    for (name, ty, constant) in constants() {
        let mut field = Field::new(literal, name, FieldSig { ty });
        field.set_constant(Some(constant));
        holder.add_field(field);
    }

    // `static int Scale(int value, int factor = 3, string unit = null) => value;`
    let mut scale = Method::public_static(
        "Scale",
        MethodSig::new_static(
            TypeSig::INT32,
            vec![TypeSig::INT32, TypeSig::INT32, TypeSig::STRING],
        ),
    )
    .with_body(Emitter::build(|e| {
        e.ldarg(0).ret();
    }));
    let mut factor = Param::new(2, "factor");
    factor.flags |= ParamFlags::Optional;
    factor.set_constant(Some(Constant::new(3i32)));
    let mut unit = Param::new(3, "unit");
    unit.flags |= ParamFlags::Optional;
    unit.set_constant(Some(Constant::null()));
    scale.params = vec![
        Entry::new(Param::new(1, "value")),
        Entry::new(factor),
        Entry::new(unit),
    ];
    let scale = holder.add_method(scale);

    let mut property = Property::new(
        PropertyFlags::empty(),
        "Factor",
        PropertySig {
            has_this: false,
            ty: TypeSig::INT32,
            params: Vec::new(),
        },
    );
    property.set_constant(Some(Constant::new(7i32)));
    property.getter = Some(scale);
    holder.add_property(property);

    let reloaded = Module::from_bytes(&module.write().unwrap()).unwrap();
    let holder = reloaded.find_type(("Demo", "Holder")).unwrap();
    let holder = holder.get();
    for (name, _, constant) in constants() {
        let field = holder.find_field(name).unwrap();
        let field = field.get();
        assert!(field.flags.contains(FieldFlags::HasDefault), "{name}");
        assert_eq!(field.constant, Some(constant.clone()), "{name}");
        // The reloaded constant decodes to the value it was built from.
        assert_eq!(
            field.constant.as_ref().unwrap().decode(),
            constant.decode(),
            "{name}"
        );
    }
    let text = holder.find_field("Text").unwrap();
    assert_eq!(
        text.get().constant.as_ref().unwrap().decode(),
        Some(ConstantValue::String("h\u{e9}llo \u{1F600}".into()))
    );
    let lone = holder.find_field("Lone").unwrap();
    assert_eq!(
        lone.get().constant.as_ref().unwrap().utf16_units(),
        Some(vec![0x61, 0xD800])
    );

    let scale = holder.find_method("Scale").unwrap();
    let scale = scale.get();
    let default_of = |name: &str| {
        let param = scale.params.iter().find(|p| p.get().name == name).unwrap();
        let param = param.get();
        (
            param.flags.contains(ParamFlags::HasDefault),
            param.constant.as_ref().and_then(Constant::decode),
        )
    };
    assert_eq!(default_of("value"), (false, None));
    assert_eq!(default_of("factor"), (true, Some(ConstantValue::I4(3))));
    assert_eq!(default_of("unit"), (true, Some(ConstantValue::Null)));

    let factor = holder.properties[0].get();
    assert!(factor.flags.contains(PropertyFlags::HasDefault));
    assert_eq!(
        factor.constant.as_ref().and_then(Constant::decode),
        Some(ConstantValue::I4(7))
    );
}
