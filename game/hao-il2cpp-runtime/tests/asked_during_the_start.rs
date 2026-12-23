//! Asking for the runtime, and registering for its start, while the game is
//! inside `il2cpp_init`. The runtime's core library is there by then, but
//! anything that is asked of it sets its collector up a second time.
//!
//! The runtime is a stand-in, compiled here, that aborts at such a question.
//! Passes without running anything where there is no C compiler.

#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use std::ffi::{c_char, c_int, c_void, CString};
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use hao_il2cpp_runtime::{on_init, Error, Il2Cpp};

/// `il2cpp_init` sets the core library and then waits to be told to finish.
const RUNTIME: &str = r#"
#include <stdio.h>
#include <stdlib.h>
#include <unistd.h>

static volatile int core_library, may_finish, returned;
static __thread void *thread;
static void started(const char *name) {
    if (!returned) {
        fprintf(stderr, "%s before the runtime started\n", name);
        abort();
    }
}
int il2cpp_init(const char *name) {
    core_library = 1;
    while (!may_finish) usleep(1000);
    returned = 1;
    return 1;
}
void finish_starting(void) { may_finish = 1; }
void *il2cpp_get_corlib(void) { return core_library ? (void *)&core_library : 0; }
void *il2cpp_domain_get(void) { started("il2cpp_domain_get"); return (void *)&core_library; }
void *il2cpp_thread_attach(void *domain) { started("il2cpp_thread_attach"); return thread = domain; }
void *il2cpp_thread_current(void) { return thread; }
void il2cpp_thread_detach(void *attached) { thread = 0; }
"#;

/// Compiles the stand-in to `library`; false with no C compiler.
fn compile_runtime(library: &Path) -> bool {
    let declared = include_str!("../src/api.rs").lines().filter_map(|line| {
        let (name, _) = line.trim().split_once(": fn(")?;
        name.starts_with("il2cpp_").then_some(name)
    });
    let others: String = declared
        .filter(|name| !RUNTIME.contains(&format!("{name}(")))
        .map(|name| format!("void *{name}(void) {{ started(\"{name}\"); return 0; }}\n"))
        .collect();
    let source = library.with_extension("c");
    std::fs::write(&source, format!("{RUNTIME}{others}")).unwrap();
    match Command::new("cc")
        .args(["-shared", "-fPIC", "-o"])
        .args([library, &source])
        .status()
    {
        Ok(status) => {
            assert!(status.success());
            true
        }
        Err(error) => {
            eprintln!("skipping: no C compiler: {error}");
            false
        }
    }
}

#[test]
fn nothing_is_asked_of_a_runtime_that_is_still_starting() {
    static CALLED: AtomicUsize = AtomicUsize::new(0);
    let count = |_: &'static Il2Cpp| {
        CALLED.fetch_add(1, Ordering::SeqCst);
        Ok(())
    };

    let folder = std::env::temp_dir().join(format!("hao-il2cpp-starting-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let library = folder.join("GameAssembly.so");
    if !compile_runtime(&library) {
        return;
    }

    // Registered before the game loads its binary, as a preloaded mod does.
    on_init(count);
    let path = CString::new(library.to_str().unwrap()).unwrap();
    // SAFETY: the stand-in has no constructors, and exports both functions
    // with these signatures.
    let (init, finish_starting) = unsafe {
        let handle = libc::dlopen(path.as_ptr(), libc::RTLD_NOW);
        assert!(!handle.is_null());
        let symbol = |name: &std::ffi::CStr| -> *mut c_void {
            let address = libc::dlsym(handle, name.as_ptr());
            assert!(!address.is_null());
            address
        };
        (
            std::mem::transmute::<*mut c_void, extern "C" fn(*const c_char) -> c_int>(symbol(
                c"il2cpp_init",
            )),
            std::mem::transmute::<*mut c_void, extern "C" fn()>(symbol(c"finish_starting")),
        )
    };

    let game = std::thread::spawn(move || init(c"game".as_ptr()));
    let il2cpp = Il2Cpp::loaded().unwrap();
    // SAFETY: this function only reads whether the core library is there.
    while unsafe { (il2cpp.api().il2cpp_get_corlib)() }.is_null() {
        std::thread::yield_now();
    }
    for _ in 0..2 {
        assert!(matches!(Il2Cpp::started(), Err(Error::NotStarted)));
        on_init(count);
        assert_eq!(CALLED.load(Ordering::SeqCst), 0);
    }

    finish_starting();
    assert_eq!(game.join().unwrap(), 1);
    assert_eq!(CALLED.load(Ordering::SeqCst), 3);
    assert!(Il2Cpp::started_attached().is_ok());
    il2cpp.detach_thread();
    std::fs::remove_dir_all(&folder).unwrap();
}
