//! Attaching while another thread is still starting Mono is an error to try
//! again after, and attaching to one that started long ago works at once.

#![cfg(all(feature = "mono", target_os = "linux", target_env = "gnu"))]

use std::{
    ffi::{c_char, c_void},
    path::{Path, PathBuf},
    process::Command,
    sync::Barrier,
    time::Duration,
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

/// Set in a child process, to the Mono library it uses.
const LIBRARY: &str = "HAO_MONO_ATTACH_WHILE_STARTING";
/// How many processes race an attach against the start, for each library.
const RACES: usize = 60;
/// How long a child process may take, in seconds, before it is ended.
const CHILD_TIME_LIMIT: u32 = 60;

/// The system's Mono libraries, one for each of its two collectors.
fn system_libraries() -> Vec<PathBuf> {
    ["libmonosgen-2.0.so", "libmonoboehm-2.0.so"]
        .into_iter()
        .filter_map(|name| {
            ["/usr/lib", "/usr/local/lib", "/usr/lib/x86_64-linux-gnu"]
                .into_iter()
                .map(|directory| Path::new(directory).join(name))
                .find(|path| path.exists())
        })
        .collect()
}

/// `static class Native.Exports { static int Mul(int a, int b) => a * b; }`
fn exports_assembly() -> Vec<u8> {
    let mut module = Module::new("Starting", ModuleKind::Dll, TargetRuntime::NetFramework);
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

/// Loads Mono and starts it, as a game does.
fn start_mono(path: &Path) {
    // SAFETY: loading Mono's library runs nothing of its own, and the
    // signature is that of Mono's embedding API.
    unsafe {
        let library = native::Library::open(path).unwrap();
        let start: native::Symbol<
            unsafe extern "C" fn(*const c_char, *const c_char) -> *mut c_void,
        > = library.get(c"mono_jit_init_version").unwrap();
        assert!(!start(c"game".as_ptr(), c"v4.0.30319".as_ptr()).is_null());
        std::mem::forget(library);
    }
}

fn options(path: &Path) -> MonoOptions {
    MonoOptions {
        library: Some(path.to_owned()),
        ..Default::default()
    }
}

/// Calls managed code on this thread, and checks that the thread has the
/// context that every thread of a started runtime has.
fn call_managed(runtime: &Runtime, path: &Path) {
    let multiply = runtime
        .method_pointer("Starting", "Native.Exports", "Mul")
        .unwrap();
    // SAFETY: `int Mul(int, int)` is static.
    let product = unsafe { runtime.invoke(multiply as usize, &[6, 7]) }.unwrap();
    assert_eq!(product as i32, 42);
    let library = native::Library::loaded(path).unwrap();
    // SAFETY: the signature is that of Mono's embedding API, and the call
    // above has attached this thread.
    let context = unsafe {
        let current: native::Symbol<unsafe extern "C" fn() -> *mut c_void> =
            library.get(c"mono_context_get").unwrap();
        current()
    };
    assert!(!context.is_null(), "the thread has no context");
}

/// Keeps a child process from leaving a core dump or running forever.
fn limit_this_process() {
    let no_core = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: both only change limits of this process.
    unsafe {
        assert_eq!(libc::setrlimit(libc::RLIMIT_CORE, &no_core), 0);
        libc::alarm(CHILD_TIME_LIMIT);
    }
}

/// Runs `test` of this file in its own process, which uses `library`. The
/// error is how it ended and what it wrote.
fn run_in_child(test: &str, library: &Path) -> Result<(), String> {
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture"])
        .env(LIBRARY, library)
        .env("MONO_CRASH_NOFILE", "1")
        .env("MONO_DEBUG", "no-gdb-backtrace")
        .output()
        .unwrap();
    if output.status.success() {
        return Ok(());
    }
    Err(format!(
        "{:?}\n{}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    ))
}

#[test]
fn an_attach_during_the_start_can_be_retried() {
    if let Some(path) = std::env::var_os(LIBRARY).map(PathBuf::from) {
        limit_this_process();
        let game = std::thread::spawn({
            let path = path.clone();
            move || {
                start_mono(&path);
                // The game's main thread goes on; it does not leave Mono.
                std::thread::sleep(Duration::from_millis(50));
            }
        });
        // From before the library is loaded until the runtime is up.
        let runtime = loop {
            match Runtime::mono_attach(&options(&path)) {
                Ok(runtime) => break runtime,
                Err(_) if !game.is_finished() => std::hint::spin_loop(),
                Err(error) => panic!("Mono has started, yet: {error}"),
            }
        };
        runtime
            .load_assembly_bytes("Starting", &exports_assembly())
            .unwrap();
        call_managed(&runtime, &path);
        game.join().unwrap();
        return;
    }
    let libraries = system_libraries();
    if libraries.is_empty() {
        eprintln!("skipping: no system Mono was found");
    }
    for library in libraries {
        let failures: Vec<String> = (0..RACES)
            .filter_map(|_| {
                run_in_child("an_attach_during_the_start_can_be_retried", &library).err()
            })
            .collect();
        assert!(
            failures.is_empty(),
            "{} of {RACES} processes failed with {}, the first with {}",
            failures.len(),
            library.display(),
            failures[0]
        );
    }
}

#[test]
fn threads_attach_to_a_mono_that_started_earlier() {
    const THREADS: usize = 8;
    if let Some(path) = std::env::var_os(LIBRARY).map(PathBuf::from) {
        limit_this_process();
        start_mono(&path);
        let start_together = Barrier::new(THREADS);
        std::thread::scope(|scope| {
            for _ in 0..THREADS {
                scope.spawn(|| {
                    start_together.wait();
                    let runtime = Runtime::mono_attach(&options(&path)).unwrap();
                    runtime
                        .load_assembly_bytes("Starting", &exports_assembly())
                        .unwrap();
                    call_managed(&runtime, &path);
                });
            }
        });
        // The thread that started Mono is attached already.
        call_managed(&Runtime::mono_attach(&options(&path)).unwrap(), &path);
        return;
    }
    let libraries = system_libraries();
    if libraries.is_empty() {
        eprintln!("skipping: no system Mono was found");
    }
    for library in libraries {
        for _ in 0..10 {
            if let Err(failure) =
                run_in_child("threads_attach_to_a_mono_that_started_earlier", &library)
            {
                panic!("failed with {}: {failure}", library.display());
            }
        }
    }
}
