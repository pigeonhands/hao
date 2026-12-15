//! The opt-in metadata tricks (unsorted tables, decoy stream), now expressed as
//! protections that register their write-time hooks through `on_write` and are
//! aggregated by the obfuscator's write path.

use hao::dotnet::WriterOptions;
use hao::prelude::well_known::SystemType;
use hao::prelude::*;
use hao_obf::pipeline::Protection;
use hao_obf::protections::metadata_tricks::{DecoyStream, UnsortedTables};
use hao_obf::Obfuscator;

/// A small module with a type and a method, so the written image has real
/// metadata tables and heaps to perturb.
fn sample() -> Module {
    let mut module = Module::new("Sample", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let object = module.corlib_type(SystemType::Object).unwrap();
    let ty = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "App",
        "Widget",
        Some(object),
    ));
    ty.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static,
            "Noop",
            MethodSig::new_static(TypeSig::VOID, vec![]),
        )
        .with_body(Emitter::build(|e| {
            e.ret();
        })),
    );
    module
}

/// Locates the CLI metadata root (`BSJB`) in a written image and returns, for
/// each metadata stream, its name and byte offset from the metadata root.
fn metadata_streams(image: &[u8]) -> Vec<(String, usize)> {
    const SIGNATURE: [u8; 4] = [0x42, 0x53, 0x4A, 0x42]; // "BSJB"
    let root = image
        .windows(4)
        .position(|w| w == SIGNATURE)
        .expect("metadata root (BSJB) present");

    let read_u16 = |off: usize| u16::from_le_bytes([image[off], image[off + 1]]);
    let read_u32 = |off: usize| {
        u32::from_le_bytes([image[off], image[off + 1], image[off + 2], image[off + 3]])
    };

    // MetadataRoot: signature(4) major(2) minor(2) reserved(4) version_len(4)
    // version(version_len, padded to 4) flags(2) stream_count(2) then headers.
    let version_len = read_u32(root + 12) as usize;
    let version_padded = version_len.div_ceil(4) * 4;
    let mut off = root + 16 + version_padded;
    let stream_count = read_u16(off + 2) as usize;
    off += 4;

    let mut streams = Vec::new();
    for _ in 0..stream_count {
        let stream_offset = read_u32(off) as usize;
        // StreamHeader: offset(4) size(4) name(null-terminated, padded to 4).
        let name_start = off + 8;
        let name_end = (name_start..image.len())
            .find(|&i| image[i] == 0)
            .expect("stream name terminator");
        let name = String::from_utf8_lossy(&image[name_start..name_end]).into_owned();
        let name_len_padded = (name_end - name_start + 1).div_ceil(4) * 4;
        off = name_start + name_len_padded;
        streams.push((name, root + stream_offset));
    }
    streams
}

/// Reads the `Sorted` table mask from the `#~` (compressed tables) stream.
fn sorted_mask(image: &[u8]) -> u64 {
    let streams = metadata_streams(image);
    let (_, tables_at) = streams
        .iter()
        .find(|(name, _)| name == "#~" || name == "#-")
        .expect("tables stream present");
    // TablesStream header: reserved(4) major(1) minor(1) heap_sizes(1)
    // reserved(1) valid(8) sorted(8).
    let sorted_off = tables_at + 16;
    u64::from_le_bytes(image[sorted_off..sorted_off + 8].try_into().unwrap())
}

#[test]
fn metadata_tricks_change_the_output_but_still_parse() {
    let module = sample();

    let plain = Obfuscator::new().write(&module).expect("plain write");
    let unsorted = Obfuscator::new()
        .with_unsorted_tables()
        .write(&module)
        .expect("unsorted write");
    let decoy = Obfuscator::new()
        .with_decoy_stream()
        .write(&module)
        .expect("decoy write");
    let both = Obfuscator::new()
        .with_unsorted_tables()
        .with_decoy_stream()
        .write(&module)
        .expect("both write");

    // Each trick changes the written metadata.
    assert_ne!(plain, unsorted, "unsorted tables change the output");
    assert_ne!(plain, decoy, "the decoy stream changes the output");
    assert_ne!(plain, both);
    assert_ne!(unsorted, decoy);

    // All of them still parse, and the type survives.
    for (label, bytes) in [
        ("plain", &plain),
        ("unsorted", &unsorted),
        ("decoy", &decoy),
        ("both", &both),
    ] {
        let reloaded =
            Module::from_bytes(bytes).unwrap_or_else(|e| panic!("{label} must reload: {e}"));
        assert!(
            reloaded.find_type(("App", "Widget")).is_some(),
            "{label}: the type survives the round-trip"
        );
    }
}

/// Builds the write directly through the `on_write` push seam: hand each
/// protection a `WriterOptions` to register its hooks into, then write with
/// those options. The trick lands in the image exactly as through the
/// obfuscator's aggregated write path: `SORTED = 0` for unsorted tables, an
/// extra stream for the decoy.
#[test]
fn trick_protections_register_hooks_via_on_write() {
    let module = sample();

    // A plain write advertises a non-zero SORTED mask and the fixed stream set.
    let plain = Obfuscator::new().write(&module).expect("plain write");
    assert_ne!(sorted_mask(&plain), 0, "plain write sorts its tables");
    let plain_streams = metadata_streams(&plain).len();

    // `on_write` lets the UnsortedTables protection register its hook, which
    // advertises SORTED = 0.
    let mut options = WriterOptions::default();
    UnsortedTables::new().on_write(&mut options);
    let unsorted = module
        .write_with_options(options)
        .expect("unsorted write via on_write");
    assert_eq!(
        sorted_mask(&unsorted),
        0,
        "the UnsortedTables protection advertises SORTED = 0"
    );
    assert!(
        Module::from_bytes(&unsorted).is_ok(),
        "the unsorted image still reloads"
    );

    // Likewise the DecoyStream protection registers a hook that appends an
    // extra metadata stream.
    let mut options = WriterOptions::default();
    DecoyStream::new().on_write(&mut options);
    let decoy = module
        .write_with_options(options)
        .expect("decoy write via on_write");
    let decoy_streams = metadata_streams(&decoy);
    assert_eq!(
        decoy_streams.len(),
        plain_streams + 1,
        "the DecoyStream protection appends one extra stream"
    );
    assert!(
        Module::from_bytes(&decoy).is_ok(),
        "the decoy image still reloads"
    );
}
