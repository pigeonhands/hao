//! Attaching in a process that has two Mono libraries loaded, the first of
//! which was never started: the one that is running is found.

#![cfg(all(feature = "mono", target_os = "linux", target_env = "gnu"))]

use std::{
    ffi::{c_char, c_void},
    path::{Path, PathBuf},
    process::Command,
};

use hao::{
    dotnet::{
        entries::Method,
        il::{Emitter, OpCode},
        module::{ModuleKind, TargetRuntime},
        signature::{MethodSig, TypeSig},
    },
    Module,
};
use hao_runtime::{MonoOptions, Runtime};

const TEST: &str = "a_loaded_mono_that_is_not_running_is_passed_over";
/// Set in the child process, to the directory with the two libraries.
const LIBRARIES: &str = "HAO_MONO_ATTACH_LIBRARIES";

/// The library that is loaded and not started, by the first name tried.
const IDLE: &str = "libmonosgen-2.0.so";
/// The library that is running.
const RUNNING: &str = "libmonobdwgc-2.0.so";

/// The directory the system's `name` is in.
fn system_library(name: &str) -> Option<PathBuf> {
    ["/usr/lib", "/usr/local/lib", "/usr/lib/x86_64-linux-gnu"]
        .into_iter()
        .map(|directory| Path::new(directory).join(name))
        .find(|path| path.exists())
}

/// `static class Native.Exports { static int Mul(int a, int b) => a * b; }`
fn exports_assembly() -> Vec<u8> {
    let mut module = Module::new("SecondMono", ModuleKind::Dll, TargetRuntime::NetFramework);
    let exports = module.add_static_class("Native", "Exports").unwrap();
    let body = Emitter::build(|e| {
        e.ldarg(0).ldarg(1).op(OpCode::Mul).ret();
    });
    exports.add_method(
        Method::public_static(
            "Mul",
            MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32; 2]),
        )
        .with_body(body),
    );
    module.write().unwrap()
}

/// Runs in a child process, whose library path leads to the two libraries:
/// the loader finds a loaded library by a bare file name through it.
fn attach_in(directory: &Path) {
    // Stand in for the game: both are loaded, one is started.
    // SAFETY (each): loading Mono's library runs nothing of its own.
    let idle = unsafe { native::Library::open(directory.join(IDLE)) }.unwrap();
    let running = unsafe { native::Library::open(directory.join(RUNNING)) }.unwrap();
    // SAFETY: the signatures are those of Mono's embedding API.
    unsafe {
        let start: native::Symbol<
            unsafe extern "C" fn(*const c_char, *const c_char) -> *mut c_void,
        > = running.get(c"mono_jit_init_version").unwrap();
        assert!(!start(c"game".as_ptr(), c"v4.0.30319".as_ptr()).is_null());
        let root_domain: native::Symbol<unsafe extern "C" fn() -> *mut c_void> =
            idle.get(c"mono_get_root_domain").unwrap();
        assert!(root_domain().is_null(), "the first library is not running");
    }
    assert!(native::Library::loaded(IDLE).is_ok(), "it is found by name");

    let runtime = Runtime::mono_attach(&MonoOptions::default()).unwrap();
    runtime
        .load_assembly_bytes("SecondMono", &exports_assembly())
        .unwrap();
    let multiply = runtime
        .method_pointer("SecondMono", "Native.Exports", "Mul")
        .unwrap();
    // SAFETY: `int Mul(int, int)` is static.
    assert_eq!(
        unsafe { runtime.invoke(multiply as usize, &[6, 7]) }.unwrap() as i32,
        42
    );
    drop((idle, running));
}

#[test]
fn a_loaded_mono_that_is_not_running_is_passed_over() {
    if let Some(directory) = std::env::var_os(LIBRARIES) {
        attach_in(Path::new(&directory));
        return;
    }
    // The system has one Mono for each of its two collectors.
    let (Some(first), Some(second)) = (
        system_library("libmonosgen-2.0.so"),
        system_library("libmonoboehm-2.0.so"),
    ) else {
        eprintln!("skipping: the system Mono's two libraries were not found");
        return;
    };
    let directory = std::env::temp_dir().join(format!("hao-two-monos-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::copy(first, directory.join(IDLE)).unwrap();
    std::fs::copy(second, directory.join(RUNNING)).unwrap();
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", TEST, "--nocapture"])
        .env(LIBRARIES, &directory)
        .env("LD_LIBRARY_PATH", &directory)
        .env("MONO_CRASH_NOFILE", "1")
        .output();
    let _ = std::fs::remove_dir_all(&directory);
    let output = output.unwrap();
    assert!(
        output.status.success(),
        "{TEST} failed in its own process ({:?}):\n{}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
