#![no_main]
//! Fuzz the metadata reader with valid PE framing: the fuzzer's bytes become the
//! metadata region of an otherwise well-formed assembly, so mutations drive the
//! table, heap, signature, and method-body readers instead of being rejected at
//! the PE layer. The reader must return an error, never panic.

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    hao_roundtrip::fuzz::metadata(data);
});
