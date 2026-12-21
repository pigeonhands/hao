//! The structural validator on the write seam ([`MetadataEdit::validate`]),
//! wired in automatically when a hook is registered. It must reject accidental
//! corruption (dangling heap offsets, out-of-range tokens, broken run-lists)
//! while letting every intentional metadata trick write cleanly.

use hao::dotnet::{
    CodedToken, FieldTableOffset, MetadataEdit, MetadataTable, StringsStreamOffset,
    TypeDefOrRefToken, WriterHook, WriterOptions,
};
use hao::prelude::well_known::SystemType;
use hao::prelude::*;

/// A module with two user types; the first carries two fields, so the `Field`
/// table has rows to point run-lists at.
fn sample_module() -> Module {
    let mut module = Module::new("Validate", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let object = module.corlib_type(SystemType::Object).unwrap();

    let first = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "NS",
        "First",
        Some(object.clone()),
    ));
    first.add_field(Field::new(
        FieldFlags::Private,
        "a",
        FieldSig { ty: TypeSig::INT32 },
    ));
    first.add_field(Field::new(
        FieldFlags::Private,
        "b",
        FieldSig { ty: TypeSig::INT32 },
    ));

    module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "NS",
        "Second",
        Some(object),
    ));
    module
}

/// Runs a closure as an `on_metadata` hook and returns the write result.
fn write_with<F>(module: &Module, edit: F) -> hao::error::Result<Vec<u8>>
where
    F: FnMut(&mut MetadataEdit) -> hao::error::Result<()>,
{
    struct Hook<F>(F);
    impl<F: FnMut(&mut MetadataEdit) -> hao::error::Result<()>> WriterHook for Hook<F> {
        fn on_metadata(&mut self, md: &mut MetadataEdit) -> hao::error::Result<()> {
            (self.0)(md)
        }
    }
    let mut hook = Hook(edit);
    module.write_with_options(WriterOptions::default().with_hook(&mut hook))
}

#[test]
fn dangling_strings_offset_is_rejected() {
    let module = sample_module();
    let result = write_with(&module, |md| {
        let past_end = md.strings_bytes().len() as u32 + 100;
        md.type_def_rows_mut().last_mut().unwrap().name = StringsStreamOffset(past_end);
        Ok(())
    });
    assert!(result.is_err(), "a #Strings offset past the heap must fail");
}

#[test]
fn out_of_range_coded_token_is_rejected() {
    let module = sample_module();
    let result = write_with(&module, |md| {
        // `extends` is a TypeDefOrRef coded token; rid 9999 points nowhere.
        md.type_def_rows_mut().last_mut().unwrap().extends =
            CodedToken::new(TypeDefOrRefToken::TypeDef, 9999);
        Ok(())
    });
    assert!(result.is_err(), "a dangling coded token must fail");
}

#[test]
fn non_monotonic_field_list_is_rejected() {
    let module = sample_module();
    let result = write_with(&module, |md| {
        // Both in range (Field has 2 rows, so 1..=3 are valid) but decreasing.
        let rows = md.type_def_rows_mut();
        let n = rows.len();
        rows[n - 2].field_list = FieldTableOffset::new(2);
        rows[n - 1].field_list = FieldTableOffset::new(1);
        Ok(())
    });
    assert!(
        result.is_err(),
        "a field_list that decreases across owners must fail"
    );
}

#[test]
fn intentional_tricks_still_write_cleanly() {
    let module = sample_module();

    // Unsorted tables and a decoy stream: the built-in tricks.
    assert!(module
        .write_with_options(WriterOptions::default().with_unsorted_tables())
        .is_ok());
    assert!(module
        .write_with_options(WriterOptions::default().with_decoy_stream())
        .is_ok());

    // A mismatched advertised row count and a duplicated row are deliberate and
    // must pass validation untouched.
    assert!(write_with(&module, |md| {
        md.set_advertised_row_count(MetadataTable::TypeRef, 9000);
        Ok(())
    })
    .is_ok());
    assert!(write_with(&module, |md| {
        assert!(md.duplicate_last_row(MetadataTable::TypeRef));
        Ok(())
    })
    .is_ok());
}

#[test]
fn allow_malformed_metadata_lets_a_dangling_edit_through() {
    let module = sample_module();
    struct Dangle;
    impl WriterHook for Dangle {
        fn on_metadata(&mut self, md: &mut MetadataEdit) -> hao::error::Result<()> {
            let past_end = md.strings_bytes().len() as u32 + 100;
            md.type_def_rows_mut().last_mut().unwrap().name = StringsStreamOffset(past_end);
            Ok(())
        }
    }
    let mut hook = Dangle;
    let bytes = module
        .write_with_options(
            WriterOptions::default()
                .with_hook(&mut hook)
                .allow_malformed_metadata(),
        )
        .expect("validation disabled must let the dangling edit write");
    assert!(!bytes.is_empty());
}

#[test]
fn structured_row_edit_round_trips() {
    let module = sample_module();
    struct Rename;
    impl WriterHook for Rename {
        fn on_metadata(&mut self, md: &mut MetadataEdit) -> hao::error::Result<()> {
            let offset = md.add_string_no_dedup("Renamed")?;
            md.type_def_rows_mut().last_mut().unwrap().name = StringsStreamOffset(offset);
            Ok(())
        }
    }
    let mut hook = Rename;
    let bytes = module
        .write_with_options(WriterOptions::default().with_hook(&mut hook))
        .expect("a valid structured edit must write");

    let reloaded = Module::from_bytes(&bytes).unwrap();
    assert!(
        reloaded.find_type(("NS", "Renamed")).is_some(),
        "the reloaded module should carry the edited type name"
    );
    assert!(
        reloaded.find_type(("NS", "Second")).is_none(),
        "the old name should be gone"
    );
}
