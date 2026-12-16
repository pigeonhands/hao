#![no_main]
//! Anything the reader accepts and the writer emits must read back without
//! panicking — the read → write → read path stays closed on arbitrary input.

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(module) = hao::Module::from_bytes(data) {
        if let Ok(written) = module.write() {
            let _ = hao::Module::from_bytes(&written);
        }
    }
});
