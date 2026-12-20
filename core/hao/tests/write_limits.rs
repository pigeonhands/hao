//! Index columns at the 2-byte/4-byte width boundary.

use hao::prelude::well_known::SystemType;
use hao::prelude::*;

/// A table with exactly 0xFFFF rows is indexed with 2-byte columns, so a last
/// owner with an empty member run (whose list start is one past the end,
/// 0x10000) can't be encoded. The write must refuse rather than truncate the
/// start to 0, which would hand the last type every field in the module.
#[test]
fn empty_trailing_run_past_a_full_2_byte_table_is_rejected() {
    let mut module = Module::new("Limits", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let object = module.corlib_type(SystemType::Object).unwrap();
    let int32 = TypeSig::Primitive(PrimitiveType::I4);
    let holder = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "NS",
        "Holder",
        Some(object.clone()),
    ));
    // `<Module>` has no fields, so Holder's fields are rows 1..=0xFFFF.
    for index in 0..0xFFFF {
        holder.get_mut().fields.push(Entry::new(Field::new(
            FieldFlags::Public | FieldFlags::Static,
            format!("f{index}"),
            FieldSig::new(int32.clone()),
        )));
    }
    module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "NS",
        "Empty",
        Some(object),
    ));

    match module.write() {
        Err(error) => assert!(
            error.to_string().contains("does not fit"),
            "unexpected error: {error}"
        ),
        Ok(bytes) => {
            let reloaded = Module::from_bytes(&bytes).unwrap();
            let fields = |name: &str| {
                reloaded
                    .all_types()
                    .into_iter()
                    .find(|t| t.get().name == name)
                    .map(|t| t.get().fields.len())
                    .unwrap()
            };
            panic!(
                "write succeeded: Holder has {} fields, Empty has {}",
                fields("Holder"),
                fields("Empty")
            );
        }
    }
}

fn holder_module() -> (Module, Entry<TypeDef>, Entry<TypeDef>) {
    let mut module = Module::new("Dupes", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let object = module.corlib_type(SystemType::Object).unwrap();
    let first = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "NS",
        "First",
        Some(object.clone()),
    ));
    let second = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "NS",
        "Second",
        Some(object),
    ));
    (module, first, second)
}

fn assert_write_error(module: &Module, expected: &str) {
    match module.write() {
        Err(error) => assert!(
            error.to_string().contains(expected),
            "unexpected error: {error}"
        ),
        Ok(_) => panic!("the write should fail with {expected:?}"),
    }
}

/// A member listed twice would get one row but count twice in its owner's
/// list run, shifting every later type's members.
#[test]
fn a_field_listed_in_two_types_is_rejected() {
    let (module, first, second) = holder_module();
    let field = first.add_field(Field::new(
        FieldFlags::Public | FieldFlags::Static,
        "Shared",
        FieldSig::new(TypeSig::INT32),
    ));
    second.get_mut().fields.push(field);
    assert_write_error(&module, "listed more than once");
}

#[test]
fn a_method_listed_twice_is_rejected() {
    let (module, first, _) = holder_module();
    let method = first.add_method(Method::public_static(
        "Twice",
        MethodSig::new_static(TypeSig::VOID, vec![]),
    ));
    first.get_mut().methods.push(method);
    assert_write_error(&module, "listed more than once");
}

#[test]
fn a_param_listed_twice_is_rejected() {
    let (module, first, _) = holder_module();
    let method = first.add_method(Method::public_static(
        "Params",
        MethodSig::new_static(TypeSig::VOID, vec![TypeSig::INT32]),
    ));
    let param = Entry::new(Param {
        sequence: 1,
        name: "value".into(),
        ..Default::default()
    });
    method.get_mut().params.extend([param.clone(), param]);
    assert_write_error(&module, "listed more than once");
}

/// `#Strings` entries are NUL-terminated, so an embedded NUL would silently
/// truncate the name on reload.
#[test]
fn a_name_with_an_embedded_nul_is_rejected() {
    let (module, first, _) = holder_module();
    first.get_mut().name = "Fir\0st".into();
    assert_write_error(&module, "NUL");
}
