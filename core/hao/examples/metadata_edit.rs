//! The mid-build metadata seam: a [`WriterHook`] that inspects — and tweaks —
//! the assembled metadata rows and heaps *before* they are serialized, via
//! [`MetadataEdit`], driven through the same [`WriterOptions`] as the
//! final-bytes hook.
//!
//! Unlike `on_image_bytes` (which sees the finished PE), `on_metadata` runs
//! after hao builds the table rows and heaps but before serialization. It is a
//! low-level seam for the heavier metadata tricks the normal build path can't
//! express: duplicating a row in a deduplicated table, adding an
//! un-deduplicated heap entry, or advertising a mismatched row count. These
//! break naive parsers; correctness is the caller's responsibility.
//!
//! Run with:
//!
//! ```sh
//! cargo run -p hao --example metadata_edit
//! ```

use hao::dotnet::{MetadataEdit, MetadataTable, StringsStreamOffset, WriterHook, WriterOptions};
use hao::prelude::{well_known::SystemType, *};

/// A hook that edits the assembled rows and injects decoy metadata without
/// touching the [`Module`] model.
struct DecoyMetadata {
    type_refs_before: usize,
    type_refs_after: usize,
}

impl WriterHook for DecoyMetadata {
    fn on_metadata(&mut self, md: &mut MetadataEdit) -> hao::error::Result<()> {
        // Inspect: how many TypeRef rows did hao assemble?
        self.type_refs_before = md.row_count(MetadataTable::TypeRef);

        // Bypass heap dedup: store a blob even though it may already exist.
        let offset = md.add_blob_no_dedup(b"hao-decoy")?;
        println!("un-deduplicated blob stored at #Blob offset {offset}");

        // Structured row edit: rename the last TypeDef by pointing its `name`
        // column at a freshly interned string. Reach for the raw column types
        // through `hao::dotnet`.
        let renamed = md.add_string_no_dedup("Renamed")?;
        md.type_def_rows_mut().last_mut().unwrap().name = StringsStreamOffset(renamed);
        println!("renamed the last TypeDef to \"Renamed\"");

        // Push a row directly: clone the last TypeRef as a decoy. (The built-in
        // `duplicate_last_row` does the same for a single table.)
        if let Some(last) = md.type_ref_rows().last().cloned() {
            md.type_ref_rows_mut().push(last);
            println!("pushed a duplicate TypeRef decoy row");
        }

        self.type_refs_after = md.row_count(MetadataTable::TypeRef);

        // Confirm the edits are still structurally sound (no dangling offsets or
        // broken run-lists). The writer runs this automatically after the hook,
        // but calling it here surfaces a mistake at its source.
        md.validate()?;
        println!("metadata validated: structurally sound");
        Ok(())
    }
}

fn main() -> hao::error::Result<()> {
    // A tiny module that references System.Object, so it has a TypeRef to copy.
    let mut module = Module::new("Demo", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let object = module.corlib_type(SystemType::Object)?;
    let ty = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
        "Demo",
        "Util",
        Some(object),
    ));
    let m = ty.add_method(Method::new(
        MethodFlags::Public | MethodFlags::Static,
        "Nop",
        MethodSig::new_static(TypeSig::VOID, vec![]),
    ));
    m.get_mut().body = Some(Emitter::build(|e| {
        e.ret();
    }));

    // Write through the mid-build hook. `WriterOptions::default()` reproduces
    // the plain `Module::write` behavior, so the seam is fully opt-in — with no
    // `on_metadata` override the output stays byte-identical.
    let mut hook = DecoyMetadata {
        type_refs_before: 0,
        type_refs_after: 0,
    };
    let bytes = module.write_with_options(WriterOptions::default().with_hook(&mut hook))?;

    println!(
        "TypeRef rows: {} before, {} after",
        hook.type_refs_before, hook.type_refs_after
    );
    assert_eq!(hook.type_refs_after, hook.type_refs_before + 1);

    // The irregular image still loads, the rename took effect, and the code is
    // intact under the new type name.
    let reloaded = Module::from_bytes(&bytes)?;
    assert!(reloaded.find_method("Demo.Renamed", "Nop").is_some());
    println!("verified: edited image still loads ({} bytes)", bytes.len());

    Ok(())
}
