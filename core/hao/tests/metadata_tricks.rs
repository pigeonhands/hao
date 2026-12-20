//! The cheap metadata tricks on `WriterOptions`: unsorted tables and a decoy
//! stream. Each must stay runtime-legal (reloads cleanly) while changing the
//! metadata exactly where expected.

use hao::dotnet::{ImageBytesPhase, ShrinkDataDirectoriesHook, WriterHook, WriterOptions};
use hao::prelude::well_known::SystemType;
use hao::prelude::*;

/// The SORTED bitmask the writer stamps when the tables are sorted.
const SORTED_MASK: u64 = 0x0000_1600_3301_FA00;

/// Parses the metadata root out of a PE image: the `#~` SORTED mask and the
/// list of stream names. Locates the root by its `BSJB` signature.
fn metadata(image: &[u8]) -> (u64, Vec<String>) {
    let root = image
        .windows(4)
        .position(|w| w == [0x42, 0x53, 0x4A, 0x42])
        .expect("metadata root signature");
    let md = &image[root..];
    let u32_at = |o: usize| u32::from_le_bytes(md[o..o + 4].try_into().unwrap());
    let u16_at = |o: usize| u16::from_le_bytes(md[o..o + 2].try_into().unwrap());

    let version_len = u32_at(12) as usize;
    let mut o = 16 + version_len + 2; // skip version string and the flags field
    let count = u16_at(o);
    o += 2;

    let mut names = Vec::new();
    let mut tables_offset = 0usize;
    for _ in 0..count {
        let stream_offset = u32_at(o) as usize;
        o += 8; // offset + size
        let name_start = o;
        while md[o] != 0 {
            o += 1;
        }
        let name = String::from_utf8_lossy(&md[name_start..o]).into_owned();
        o += 1; // null terminator
        while !(o - name_start).is_multiple_of(4) {
            o += 1; // name is padded to a 4-byte boundary
        }
        if name == "#~" || name == "#-" {
            tables_offset = stream_offset;
        }
        names.push(name);
    }

    // The tables stream: reserved(4) + version(4) + valid(8), then SORTED(8).
    let sorted = u64::from_le_bytes(
        md[tables_offset + 16..tables_offset + 24]
            .try_into()
            .unwrap(),
    );
    (sorted, names)
}

/// A module with a handful of attributed types, so the sort-dependent tables
/// (custom attribute, nested class) carry rows.
fn sample_module() -> Module {
    let mut module = Module::new("Tricks", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let object = module.corlib_type(SystemType::Object).unwrap();
    let serializable = module
        .corlib_attribute(("System", "SerializableAttribute"))
        .unwrap();

    for i in 0..3 {
        let ty = module.add_type(TypeDef::new(
            TypeAttributes::Public,
            "NS",
            format!("T{i}"),
            Some(object.clone()),
        ));
        ty.get_mut()
            .add_attribute(CustomAttribute::without_arguments(serializable.clone()));
        let nested = ty.add_nested_type(TypeDef::new(
            TypeAttributes::NestedPublic,
            "",
            format!("Inner{i}"),
            Some(object.clone()),
        ));
        nested
            .get_mut()
            .add_attribute(CustomAttribute::without_arguments(serializable.clone()));
    }
    module
}

#[test]
fn default_write_is_sorted_with_five_streams() {
    let module = sample_module();
    let bytes = module.write().unwrap();
    assert!(Module::from_bytes(&bytes).is_ok());

    let (sorted, names) = metadata(&bytes);
    assert_eq!(sorted, SORTED_MASK);
    assert_eq!(names, ["#~", "#Strings", "#US", "#GUID", "#Blob"]);
}

#[test]
fn unsorted_tables_flag_clears_the_mask_and_still_parses() {
    let module = sample_module();
    let bytes = module
        .write_with_options(WriterOptions::default().with_unsorted_tables())
        .unwrap();

    // Still runtime-legal: the loader re-sorts.
    let reloaded = Module::from_bytes(&bytes).unwrap();
    assert_eq!(reloaded.all_types().len(), module.all_types().len());

    let (sorted, _) = metadata(&bytes);
    assert_eq!(sorted, 0, "SORTED mask should be zeroed");
}

#[test]
fn decoy_stream_flag_adds_a_stream_and_still_parses() {
    let module = sample_module();
    let bytes = module
        .write_with_options(WriterOptions::default().with_decoy_stream())
        .unwrap();

    let reloaded = Module::from_bytes(&bytes).unwrap();
    assert_eq!(reloaded.all_types().len(), module.all_types().len());

    let (_, names) = metadata(&bytes);
    assert_eq!(
        names.len(),
        6,
        "a sixth stream should be present: {names:?}"
    );
    assert!(names.contains(&"#Str".to_string()));
}

/// A hook that appends a checksum over all preceding image bytes — the shape of
/// a tamper-detection trailer — and runs in the final [`ImageBytesPhase::Trailer`]
/// pass.
#[derive(Default)]
struct ChecksumTrailerHook;

impl WriterHook for ChecksumTrailerHook {
    fn on_image_bytes(&mut self, bytes: &mut Vec<u8>) -> hao::error::Result<()> {
        let sum = bytes.iter().fold(0u32, |a, &b| a.wrapping_add(b as u32));
        bytes.extend_from_slice(&sum.to_le_bytes());
        Ok(())
    }

    fn image_bytes_phase(&self) -> ImageBytesPhase {
        ImageBytesPhase::Trailer
    }
}

/// A `Trailer`-phase hook runs after a `Normal`-phase in-place edit even when it
/// is registered first: the checksum trailer covers the image as
/// `ShrinkDataDirectories` left it, so re-verifying it over the final bytes
/// matches. Without the phase split the trailer would capture the pre-shrink
/// header and the stored checksum would be stale.
#[test]
fn trailer_phase_hook_runs_after_an_in_place_edit() {
    let module = sample_module();
    let bytes = module
        .write_with_options(
            WriterOptions::default()
                // Trailer hook registered BEFORE the in-place edit on purpose.
                .with_added_hook(Box::new(ChecksumTrailerHook))
                .with_added_hook(Box::new(ShrinkDataDirectoriesHook::new())),
        )
        .unwrap();

    let (body, stored) = bytes.split_at(bytes.len() - 4);
    let expected = body.iter().fold(0u32, |a, &b| a.wrapping_add(b as u32));
    assert_eq!(
        u32::from_le_bytes(stored.try_into().unwrap()),
        expected,
        "the trailer checksum must cover the final (shrunk) image"
    );

    // Sanity: ShrinkDataDirectories really did edit the image in place — the
    // trailer-only write (same trailer hook, no shrink) differs in the header.
    let trailer_only = sample_module()
        .write_with_options(WriterOptions::default().with_added_hook(Box::new(ChecksumTrailerHook)))
        .unwrap();
    assert_ne!(
        &bytes[..bytes.len() - 4],
        &trailer_only[..trailer_only.len() - 4],
        "the in-place shrink changed the image the trailer covers"
    );
}
