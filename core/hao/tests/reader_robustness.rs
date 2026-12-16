//! The reader must never panic on malformed input — it may only return an error.
//!
//! These are stable-Rust regression guards for the fuzz targets under `fuzz/`
//! (which need nightly + libFuzzer). Inputs are crafted in code rather than
//! committed as binary blobs, so the guard runs everywhere with no fixtures.

mod common;

use hao::prelude::{well_known::SystemType, *};
use hao::Module;

/// Both public readers must *return* on `data`, never panic.
fn must_not_panic(data: &[u8]) {
    let _ = Module::from_bytes(data);
    let _ = hao::io::PEFile::parse(data);
}

#[test]
fn empty_and_tiny_inputs() {
    for len in 0..=256 {
        must_not_panic(&vec![0x00u8; len]);
        must_not_panic(&vec![0xFFu8; len]);
    }
}

#[test]
fn dos_header_without_body() {
    // "MZ" then junk: enough to look like a PE start, not enough to be one.
    for tail in [0usize, 1, 2, 4, 60, 64, 128, 512] {
        let mut data = b"MZ".to_vec();
        data.extend(std::iter::repeat_n(0xAB, tail));
        must_not_panic(&data);
    }
    // A plausible e_lfanew pointing past the end must not index out of bounds.
    let mut data = vec![0u8; 64];
    data[0] = b'M';
    data[1] = b'Z';
    data[0x3c..0x40].copy_from_slice(&0x7fff_ffffu32.to_le_bytes());
    must_not_panic(&data);
}

#[test]
fn bsjb_with_absurd_stream_counts() {
    // A bare metadata-root signature followed by a huge stream count should be
    // rejected, not trusted into a giant allocation or an out-of-bounds read.
    let mut data = vec![0u8; 256];
    data[..4].copy_from_slice(b"BSJB");
    data[12..16].copy_from_slice(&4u32.to_le_bytes()); // version length
    data[16..20].copy_from_slice(b"v4.0"); // version
    data[22..24].copy_from_slice(&0xffffu16.to_le_bytes()); // stream count
    must_not_panic(&data);
}

/// The explicit per-table row cap rejects a table that declares more rows than
/// allowed, before any per-row storage is allocated — and is configurable, so a
/// caller can tighten it for untrusted input or clear it for huge assemblies.
#[test]
fn table_row_cap_is_enforced_and_configurable() {
    // A small, self-contained assembly: ~12 types means a TypeDef table of ~13
    // rows (the <Module> pseudo-type plus ours).
    let mut module = Module::new("CapTest", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let object = module.corlib_type(SystemType::Object).unwrap();
    for n in 0..12 {
        module.add_type(TypeDef::new(
            TypeAttributes::Public,
            "Cap.Test",
            format!("T{n}"),
            Some(object.clone()),
        ));
    }
    let bytes = module.write().expect("write module");

    // Default options load it fine.
    assert!(
        Module::from_bytes(&bytes).is_ok(),
        "default options should load a normal assembly"
    );

    // A cap below the real row count is rejected, not loaded and not an OOM.
    let tight = ModuleLoadOptions::default().with_max_table_rows(Some(3));
    let err = Module::from_bytes_with_options(&bytes, tight);
    assert!(
        err.is_err(),
        "a table exceeding the cap must be rejected, got {err:?}"
    );

    // Clearing the cap (and a generous one) still load the assembly.
    let no_cap = ModuleLoadOptions::default().with_max_table_rows(None);
    assert!(Module::from_bytes_with_options(&bytes, no_cap).is_ok());
    let generous = ModuleLoadOptions::default().with_max_table_rows(Some(1_000_000));
    assert!(Module::from_bytes_with_options(&bytes, generous).is_ok());
}

/// A malformed module can encode a `NestedClass` cycle — type A nested in B and
/// B nested in A. Walking nested types (e.g. [`Module::all_types`]) must
/// terminate instead of looping forever and allocating without bound. (A crafted
/// loop like this otherwise drives hao toward a multi-gigabyte allocation.)
#[test]
fn nested_type_cycle_terminates() {
    let mut module = Module::new("Cyclic", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let object = module.corlib_type(SystemType::Object).unwrap();
    let a = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "NS",
        "A",
        Some(object.clone()),
    ));
    let b = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "NS",
        "B",
        Some(object.clone()),
    ));
    // Forge the cycle directly on the nested-type lists.
    a.get_mut().nested_types.push(b.clone());
    b.get_mut().nested_types.push(a.clone());

    // Terminates, and yields each distinct type at most once (bounded).
    let all = module.all_types();
    assert!(
        all.len() < 100,
        "cyclic walk must be bounded, got {}",
        all.len()
    );
    assert!(all.iter().any(|t| t == &a), "A reachable");
    assert!(all.iter().any(|t| t == &b), "B reachable");

    // The lazy iterator must terminate too.
    let counted = module.iter_types().take(1000).count();
    assert!(counted < 100, "iterator must be bounded, got {counted}");
}

/// Truncate and bit-flip a real assembly at many positions. Needs the dotnet SDK
/// to build the fixture; skipped otherwise.
#[test]
fn mutated_real_assembly() {
    let Some(sample) = common::sample() else {
        eprintln!("dotnet SDK not available; skipping real-assembly mutations");
        return;
    };
    let bytes = &sample.bytes;

    // Every truncation.
    for cut in (0..bytes.len()).step_by(37) {
        must_not_panic(&bytes[..cut]);
    }

    // Single-byte flips spread across the image.
    let mut data = bytes.clone();
    for i in (0..data.len()).step_by(101) {
        let original = data[i];
        data[i] = original.wrapping_add(0x5a);
        must_not_panic(&data);
        data[i] = original;
    }
}
