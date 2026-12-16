#![no_main]
//! The low-level PE parser must reject malformed images with an error, never
//! panic (out-of-bounds slice, bad offsets, integer overflow in section math).

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = hao::io::PEFile::parse(data);
});
