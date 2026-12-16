//! Round-trip deliberately difficult modules, all built in code (no committed
//! binaries). See `hao_roundtrip::difficult` for how each is generated.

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
