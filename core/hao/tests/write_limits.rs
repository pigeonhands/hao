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
