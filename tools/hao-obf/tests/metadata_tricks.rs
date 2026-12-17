//! The opt-in metadata tricks (unsorted tables, decoy stream), now expressed as
//! protections that register their write-time hooks through `on_write` and are
//! aggregated by the obfuscator's write path.

use hao::dotnet::WriterOptions;
use hao::error::HaoError;
use hao::prelude::well_known::SystemType;
use hao::prelude::*;
use hao_obf::pipeline::Protection;
use hao_obf::protections::metadata_tricks::{
    DecoyStream, ShadowHeap, ShadowHeapKind, UnsortedTables,
};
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

/// Reads the PE optional header's `NumberOfRvaAndSizes`, the field the
/// data-directory-shrinking trick lowers.
fn number_of_rva_and_sizes(image: &[u8]) -> u32 {
    let e_lfanew = u32::from_le_bytes(image[0x3C..0x40].try_into().unwrap()) as usize;
    assert_eq!(&image[e_lfanew..e_lfanew + 4], b"PE\0\0", "PE signature");
    let optional = e_lfanew + 4 + 20;
    let magic = u16::from_le_bytes(image[optional..optional + 2].try_into().unwrap());
    let field = match magic {
        0x10B => optional + 92,
        0x20B => optional + 108,
        other => panic!("unexpected optional-header magic {other:#x}"),
    };
    u32::from_le_bytes(image[field..field + 4].try_into().unwrap())
}

#[test]
fn shadow_heap_prepends_a_wrong_duplicate_strings_stream_but_still_parses() {
    let module = sample();

    let plain = Obfuscator::new().write(&module).expect("plain write");
    let shadowed = Obfuscator::new()
        .with_shadow_heap()
        .write(&module)
        .expect("shadow-heap write");

    assert_ne!(plain, shadowed, "the shadow heap changes the output");

    // Two `#Strings` streams now, where a plain write has exactly one.
    let plain_strings = metadata_streams(&plain)
        .into_iter()
        .filter(|(n, _)| n == "#Strings")
        .count();
    assert_eq!(plain_strings, 1, "plain write has a single #Strings heap");

    // Two `#Strings` headers now, in header order: the decoy comes first (right
    // after `#~`), the genuine heap second. A first-wins parser binds the decoy;
    // the CoreCLR runtime (and hao) bind the last, i.e. the real heap.
    let shadowed_streams = metadata_streams(&shadowed);
    let strings: Vec<usize> = shadowed_streams
        .iter()
        .filter(|(n, _)| n == "#Strings")
        .map(|(_, off)| *off)
        .collect();
    assert_eq!(strings.len(), 2, "the shadow heap adds a second #Strings");
    // The decoy header precedes the genuine heap's header (and so its data).
    assert!(
        strings[0] < strings[1],
        "the decoy #Strings header comes before the genuine one"
    );
    // The decoy content differs from the genuine heap: the perturbation flips
    // every non-NUL byte, so a 16-byte window at each start can't be equal.
    let decoy = &shadowed[strings[0]..strings[0] + 16];
    let real = &shadowed[strings[1]..strings[1] + 16];
    assert_ne!(
        decoy, real,
        "the decoy #Strings content is perturbed, not a copy"
    );

    // A last-wins reader (hao, matching CoreCLR) binds the genuine heap and
    // shrugs the decoy off.
    let reloaded = Module::from_bytes(&shadowed).expect("shadowed image reloads");
    assert!(
        reloaded.find_type(("App", "Widget")).is_some(),
        "the type resolves through the genuine #Strings heap"
    );
}

#[test]
fn shrink_data_directories_hides_the_clr_header_from_a_naive_reader() {
    let module = sample();

    let plain = Obfuscator::new().write(&module).expect("plain write");
    let shrunk = Obfuscator::new()
        .with_shrink_data_directories()
        .write(&module)
        .expect("shrink write");

    assert_ne!(plain, shrunk, "the shrink trick changes the output");
    assert_eq!(
        number_of_rva_and_sizes(&plain),
        16,
        "a plain write advertises all 16 data directories"
    );
    assert_eq!(
        number_of_rva_and_sizes(&shrunk),
        14,
        "the shrink trick drops the CLR-header directory (index 14)"
    );

    // The trick bites: a reader that locates the metadata through directory #14
    // no longer sees a .NET image.
    assert!(
        matches!(Module::from_bytes(&shrunk), Err(HaoError::NotDotNetBinary)),
        "a strict read rejects the shrunk image as non-.NET"
    );

    // Opting into recovery scans for the `BSJB` root and loads it anyway.
    let recovered = Module::from_bytes_with_options(
        &shrunk,
        ModuleLoadOptions::default().with_recover_clr_header(true),
    )
    .expect("recover_clr_header reads the shrunk image");
    assert!(
        recovered.find_type(("App", "Widget")).is_some(),
        "the type survives recovery"
    );
}

/// A console EXE whose entry point prints `ok`, so an obfuscated copy can be
/// executed to prove it still loads and runs.
fn hello() -> Module {
    let mut module = Module::new("Hello", ModuleKind::Console, TargetRuntime::NetCore(9));
    module.add_assembly_ref((
        WellKnownModule::SystemConsole,
        Version {
            major: 9,
            ..Default::default()
        },
    ));
    let object = module.corlib_type(SystemType::Object).unwrap();
    let console = module
        .import_type_from("System.Console", SystemType::Console)
        .unwrap();
    let write_line = module
        .import_method_on(
            &console,
            "WriteLine",
            MethodSig::new_static(TypeSig::VOID, vec![TypeSig::STRING]),
        )
        .unwrap();
    let program = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
        "",
        "Program",
        Some(object),
    ));
    let main = program.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            "Main",
            MethodSig::new_static(TypeSig::VOID, vec![]),
        )
        .with_body(Emitter::build(|e| {
            e.ldstr("ok").emit(Instruction::call(write_line));
            e.ret();
        })),
    );
    module.entry_point = Some(main);
    module
}

fn has(cmd: &str) -> bool {
    std::process::Command::new(cmd)
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// Writes `bytes` as `Hello.dll` + runtimeconfig and runs it under CoreCLR,
/// returning its stdout. `None` if `dotnet` isn't installed.
fn run_coreclr(bytes: &[u8], name: &str) -> Option<String> {
    if !has("dotnet") {
        eprintln!("skipping: dotnet not installed");
        return None;
    }
    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("Hello.dll"), bytes).unwrap();
    std::fs::write(
        dir.join("Hello.runtimeconfig.json"),
        r#"{"runtimeOptions":{"tfm":"net9.0","framework":{"name":"Microsoft.NETCore.App","version":"9.0.0"}}}"#,
    )
    .unwrap();
    let out = std::process::Command::new("dotnet")
        .arg(dir.join("Hello.dll"))
        .output()
        .expect("spawn dotnet");
    assert!(
        out.status.success(),
        "{name} failed to run: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    Some(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// The shadow-heap trick executes cleanly on CoreCLR: the genuine heap binds.
#[test]
fn shadow_heap_still_runs_on_coreclr() {
    let module = hello();
    let bytes = Obfuscator::new()
        .with_shadow_heap()
        .write(&module)
        .expect("shadow-heap write");
    if let Some(stdout) = run_coreclr(&bytes, "shadow_heap") {
        assert_eq!(stdout, "ok", "the shadowed assembly runs and prints ok");
    }
}

/// Shadowing each heap in turn runs on CoreCLR, which confirms the runtime binds
/// the *last* stream of a duplicated name for every heap: the decoy is emitted
/// first with wrong content, so if the runtime bound the first stream the `ldstr`
/// (`#US`), the signatures (`#Blob`), the names (`#Strings`) or the MVID
/// (`#GUID`) would resolve into garbage and the program would not print `ok`.
#[test]
fn shadow_heap_is_last_wins_for_every_heap_on_coreclr() {
    for (heap, label) in [
        (ShadowHeapKind::Strings, "shadow_strings"),
        (ShadowHeapKind::UserStrings, "shadow_us"),
        (ShadowHeapKind::Blob, "shadow_blob"),
        (ShadowHeapKind::Guid, "shadow_guid"),
    ] {
        let module = hello();
        let bytes = Obfuscator::new()
            .add_protection(ShadowHeap::for_heap(heap))
            .write(&module)
            .unwrap_or_else(|e| panic!("{label} write: {e}"));
        if let Some(stdout) = run_coreclr(&bytes, label) {
            assert_eq!(
                stdout, "ok",
                "{label}: the genuine (last) heap binds and runs"
            );
        }
    }
}

/// The data-directory-shrink trick's runtime-legality gate on CoreCLR.
#[test]
fn shrink_data_directories_still_runs_on_coreclr() {
    let module = hello();
    let bytes = Obfuscator::new()
        .with_shrink_data_directories()
        .write(&module)
        .expect("shrink write");
    if let Some(stdout) = run_coreclr(&bytes, "shrink_data_directories") {
        assert_eq!(stdout, "ok", "the shrunk assembly runs and prints ok");
    }
}
