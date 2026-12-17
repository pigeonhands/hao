//! Round-trip deliberately difficult modules, all built in code (no committed
//! binaries). See `hao_roundtrip::difficult` for how each is generated.

use hao::prelude::{ModuleKind, ModuleLoadOptions, TargetRuntime};
use hao::Module;
use hao_roundtrip::{difficult, signature};

/// A per-type signature, sorted so the comparison doesn't depend on table order.
fn sorted_signature(module: &Module) -> Vec<(String, usize, usize, usize)> {
    let mut sig = signature(module);
    sig.sort();
    sig
}

/// Every trick preserves the base module's semantics: hao reads the tricky
/// bytes back without panicking and recovers the same types, fields, methods,
/// and instruction counts as the untricked base.
#[test]
fn difficult_modules_preserve_semantics() {
    let plain = difficult::plain_bytes();
    let base = Module::from_bytes(&plain).expect("load base");
    let base_sig = sorted_signature(&base);

    for variant in difficult::hook_variants() {
        // Non-vacuous: the trick actually changed the written image.
        assert_ne!(
            variant.bytes, plain,
            "{}: trick produced bytes identical to the plain write",
            variant.name
        );

        // hao reads the difficult module (no panic, no error).
        let reloaded = match Module::from_bytes(&variant.bytes) {
            Ok(m) => m,
            Err(e) => panic!("{}: hao failed to read the module: {e}", variant.name),
        };

        // Semantics survive the trick.
        assert_eq!(
            sorted_signature(&reloaded),
            base_sig,
            "{}: model changed across the trick",
            variant.name
        );
    }
}

/// The duplicate/extra-stream tricks really do emit the stream in the image —
/// proof the generators aren't silently no-ops.
#[test]
fn stream_tricks_are_present_in_the_image() {
    let by_name: std::collections::HashMap<_, _> = difficult::hook_variants()
        .into_iter()
        .map(|v| (v.name, v.bytes))
        .collect();

    let count = |bytes: &[u8], want: &str| {
        difficult::stream_names(bytes)
            .iter()
            .filter(|n| n.as_str() == want)
            .count()
    };

    assert_eq!(count(&by_name["double_blob_stream"], "#Blob"), 2);
    assert_eq!(count(&by_name["double_strings_stream"], "#Strings"), 2);
    assert_eq!(count(&by_name["#US"], "#US"), 2);
    assert_eq!(count(&by_name["#GUID"], "#GUID"), 2);
    assert_eq!(count(&by_name["decoy_stream"], "#Str"), 1);
    assert_eq!(count(&by_name["unknown_stream"], "#Junk"), 1);
}

/// [`ModuleLoadOptions::with_strict_missing_heaps`] toggles the hard stop on an
/// absent heap. Strict rejects the image with a "no blob stream" error; the
/// default substitutes an empty heap and reads past that point — any later
/// failure is a genuine index into the (now empty) heap, never the missing-
/// stream hard stop. A real assembly that merely *has* no blobs (all blob
/// indices 0) then loads clean; this synthetic module still references a blob,
/// so the default path only has to get strictly further than the strict one.
#[test]
fn missing_heap_hard_stop_is_toggled_by_strict_option() {
    let module = Module::new("Forwarder", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let bytes = module.write().expect("write minimal module");
    let no_blob = difficult::hide_stream(&bytes, "#Blob");

    // Strict: the absent heap itself is the error.
    let strict = ModuleLoadOptions::default().with_strict_missing_heaps(true);
    let strict_err = Module::from_bytes_with_options(&no_blob, strict)
        .expect_err("strict load rejects the missing #Blob");
    assert!(
        strict_err.to_string().contains("No blob stream"),
        "strict error should be the missing-stream hard stop, got: {strict_err}"
    );

    // Default: the hard stop is gone. The empty heap stands in, so the loader
    // gets past stream binding; it may still fail on a real blob reference, but
    // never with the missing-stream error.
    if let Err(lenient_err) = Module::from_bytes(&no_blob) {
        assert!(
            !lenient_err.to_string().contains("No blob stream"),
            "default load must not hit the missing-stream hard stop, got: {lenient_err}"
        );
    }
}

/// [`ModuleLoadOptions::with_strict_stream_bounds`] toggles the hard stop on a
/// stream whose declared size overruns the section's physical data into its
/// zero-filled virtual tail (the oversized-stream / "virtual segment" trick).
/// Strict rejects the image; the default clamps the stream to the bytes present
/// and loads to a module equal to the original.
#[test]
fn oversized_stream_is_toggled_by_strict_option() {
    let module = Module::new("Forwarder", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let bytes = module.write().expect("write minimal module");
    // Inflate #Strings far past the section's physical data, leaving its bytes
    // untouched — only the directory's size field grows.
    let oversized = difficult::inflate_stream_size(&bytes, "#Strings", 0x00FF_FFFF);

    // Strict: the overrun is a hard error.
    let strict = ModuleLoadOptions::default().with_strict_stream_bounds(true);
    assert!(
        Module::from_bytes_with_options(&oversized, strict).is_err(),
        "strict load rejects the oversized stream"
    );

    // Default: the stream is clamped to the bytes present, so the module loads
    // and reads back equal to the original.
    let recovered =
        Module::from_bytes(&oversized).expect("default load clamps the oversized stream");
    assert_eq!(
        sorted_signature(&recovered),
        sorted_signature(&Module::from_bytes(&bytes).unwrap()),
        "clamped load matches the original module"
    );
}

/// With the CLI header's data directory zeroed (the header-shrinking trick),
/// hao rejects the image as non-.NET by default, but
/// [`ModuleLoadOptions::with_recover_clr_header`] recovers it by scanning for
/// the metadata root — and the recovered module matches the original.
#[test]
fn clr_header_recovery_reads_a_header_shrunk_image() {
    let base = difficult::base_module();
    let bytes = base.write().expect("write base");
    let shrunk = difficult::hide_clr_directory(&bytes);

    // Default: no CLI header means no .NET binary.
    assert!(
        Module::from_bytes(&shrunk).is_err(),
        "a zeroed CLI directory must be rejected by default"
    );

    // Opt in to recovery: the module loads and matches the untouched original.
    let opts = ModuleLoadOptions::default().with_recover_clr_header(true);
    let recovered = Module::from_bytes_with_options(&shrunk, opts)
        .expect("recovery locates the metadata root by signature");

    let mut original_sig = signature(&Module::from_bytes(&bytes).unwrap());
    let mut recovered_sig = signature(&recovered);
    original_sig.sort();
    recovered_sig.sort();
    assert_eq!(recovered_sig, original_sig);
}

/// A forged `NestedClass` cycle (A nested in B, B nested in A) must survive a
/// write → read without the nested-type walk looping forever and allocating
/// without bound. A pure 2-cycle has no top-level root, so after the round-trip
/// the cyclic pair is (correctly) unreachable from the type forest — the point
/// here is only that both writing and re-reading it terminate with a bounded,
/// finite type list rather than spinning on the cycle.
#[test]
fn nested_class_cycle_round_trips() {
    let (bytes, _module) = difficult::nested_class_cycle();
    let reloaded = Module::from_bytes(&bytes).expect("read cyclic module");

    // `all_types` terminates and is bounded despite the cycle in the metadata.
    let all = reloaded.all_types();
    assert!(all.len() < 1000, "walk must be bounded, got {}", all.len());

    // The lazy iterator terminates too (would hang on the cycle without a guard).
    assert!(reloaded.iter_types().take(5000).count() < 1000);
}
