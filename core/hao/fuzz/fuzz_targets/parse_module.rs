#![no_main]
//! The metadata reader must reject malformed input with an error, never panic.

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = hao::Module::from_bytes(data);
});
