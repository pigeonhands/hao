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

use hao::dotnet::{MetadataEdit, MetadataTable, WriterHook, WriterOptions};
use hao::prelude::{well_known::SystemType, *};

/// A hook that injects decoy metadata without touching the model.
struct DecoyMetadata {
    type_refs_before: usize,
    type_refs_after: usize,
}

impl WriterHook for DecoyMetadata {
    fn on_metadata(&mut self, md: &mut MetadataEdit) -> hao::error::Result<()> {
        // Inspect: how many TypeRef rows did hao assemble?
        self.type_refs_before = md.row_count(MetadataTable::TypeRef);

        // Bypass heap dedup: store a blob even though it may already exist.
        let offset = md.add_blob_no_dedup(b"hao-decoy");
        println!("un-deduplicated blob stored at #Blob offset {offset}");

        // Duplicate the last TypeRef row (a decoy in a table hao dedups).
        if md.duplicate_last_row(MetadataTable::TypeRef) {
            println!("duplicated the last TypeRef row");
        }

        self.type_refs_after = md.row_count(MetadataTable::TypeRef);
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

    // The irregular image still loads and its code is intact.
    let reloaded = Module::from_bytes(&bytes)?;
    assert!(reloaded.find_method("Demo.Util", "Nop").is_some());
    println!("verified: edited image still loads ({} bytes)", bytes.len());

    Ok(())
}
