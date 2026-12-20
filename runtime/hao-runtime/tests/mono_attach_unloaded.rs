//! Attaching when no Mono is running must fail without loading one: loading
//! the system Mono into a game would put a second, unrelated runtime in it.

#![cfg(all(feature = "mono", target_os = "linux", target_env = "gnu"))]

use std::path::Path;

use hao_runtime::{MonoOptions, Runtime};

fn mono_mapped() -> bool {
    std::fs::read_to_string("/proc/self/maps").is_ok_and(|maps| maps.contains("libmonosgen"))
}

/// How many shared objects the dynamic loader has ever added to this process.
/// Catches a library that was loaded and unloaded again, which the memory map
/// alone would miss.
fn objects_ever_loaded() -> u64 {
    unsafe extern "C" fn read_adds(
        info: *mut libc::dl_phdr_info,
        _size: usize,
        adds: *mut libc::c_void,
    ) -> libc::c_int {
        unsafe { *(adds as *mut u64) = (*info).dlpi_adds };
        1
    }
    let mut adds = 0u64;
    unsafe { libc::dl_iterate_phdr(Some(read_adds), (&mut adds as *mut u64).cast()) };
    adds
}

#[test]
fn attach_without_a_running_mono_loads_nothing() {
    let Some(library) = [
        "/usr/lib/libmonosgen-2.0.so",
        "/usr/lib/libmonosgen-2.0.so.1",
        "/usr/local/lib/libmonosgen-2.0.so",
    ]
    .into_iter()
    .map(Path::new)
    .find(|p| p.exists()) else {
        eprintln!("skipping: system Mono not found");
        return;
    };
    assert!(!mono_mapped(), "nothing else in this test loads Mono");
    let loaded_before = objects_ever_loaded();

    let named = MonoOptions {
        library: Some(library.to_owned()),
        ..Default::default()
    };
    assert!(Runtime::mono_attach(&named).is_err());
    assert!(!mono_mapped(), "attach loaded the named Mono");

    assert!(Runtime::mono_attach(&MonoOptions::default()).is_err());
    assert!(!mono_mapped(), "attach loaded the default Mono");
    assert_eq!(
        objects_ever_loaded(),
        loaded_before,
        "attach loaded (and unloaded) a library"
    );
}
