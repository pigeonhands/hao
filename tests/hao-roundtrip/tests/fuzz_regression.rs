//! Stable-Rust regression guard for the metadata fuzz target: parsing an
//! assembly whose metadata is arbitrary bytes must never panic. Runs without
//! nightly or libFuzzer by reusing the same PE-wrapping helper the fuzz target
//! uses, over crafted mutations.

use hao_roundtrip::fuzz;

#[test]
fn garbage_metadata_does_not_panic() {
    for len in [0usize, 1, 2, 3, 4, 8, 16, 64, 256, 1024, 4096] {
        fuzz::metadata(&vec![0x00; len]);
        fuzz::metadata(&vec![0xFF; len]);
        // A non-trivial pattern so stream offsets/sizes take varied values.
        let pattern: Vec<u8> = (0..len)
            .map(|i| (i.wrapping_mul(31) ^ 0xA5) as u8)
            .collect();
        fuzz::metadata(&pattern);
    }
}

#[test]
fn mutated_real_metadata_does_not_panic() {
    let base = fuzz::template_metadata();
    assert!(!base.is_empty(), "template metadata should not be empty");

    // The unmutated metadata parses (sanity: the harness wraps a valid image).
    fuzz::metadata(&base);

    // Single-byte perturbations spread across the whole metadata blob — these
    // keep enough structure that the table, heap, signature, and body readers
    // are actually reached with corrupted offsets and lengths.
    let mut data = base.clone();
    for i in (0..data.len()).step_by(7) {
        let original = data[i];
        for delta in [0x01u8, 0x7f, 0x80, 0xff] {
            data[i] = original.wrapping_add(delta);
            fuzz::metadata(&data);
        }
        data[i] = original;
    }

    // Progressive truncations.
    for cut in (0..base.len()).step_by(13) {
        fuzz::metadata(&base[..cut]);
    }
}
