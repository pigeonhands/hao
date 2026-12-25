//! Keeps the runtime from replacing a hooked method's code.
//!
//! With tiered compilation, a method that is called often is compiled again,
//! optimized, on a background thread, and its callers move to the new code. A
//! hook is a patch in the old code, so it would stop running.
//!
//! While a method is hooked, its recompilations are refused: the JIT's
//! `compileMethod` is hooked too, and answers the background thread that the
//! method can't be compiled. The runtime then keeps the code the method has. The
//! alternative, patching each new version, would leave a gap: the code is only
//! written to its final address after `compileMethod` returned, and may run from
//! then on.
//!
//! The JIT is reached through its exported `getJit`, whose result is an object
//! with `compileMethod` as its first virtual method. That layout is a contract
//! between the runtime and the JIT it ships with, not a public one, so it is only
//! relied on once a test compilation has been seen going through it. It has been
//! the same since .NET 8. Otherwise nothing is changed, a
//! warning is logged, and hooks work until their method is recompiled.

use std::{
    cell::Cell,
    collections::HashMap,
    ffi::c_void,
    ptr::NonNull,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Mutex, OnceLock,
    },
    time::{Duration, Instant},
};

use crate::{memory::check_readable, Error, Result};

/// The first .NET version whose `ICorJitCompiler::compileMethod` is the first
/// virtual method, takes `(this, ICorJitInfo*, CORINFO_METHOD_INFO*, unsigned,
/// uint8_t**, uint32_t*)`, and whose `CORINFO_METHOD_INFO` starts with the
/// method handle. No last one: a test compilation tells whether it still holds.
const FIRST_VERSION: u16 = 8;
/// The name of the thread the runtime recompiles methods on starts with this:
/// `.NET Tiered Compilation Worker` up to .NET 10, `.NET Tiered JIT` since. Linux
/// keeps 15 bytes of a thread's name.
const WORKER_THREAD_NAME: &str = ".NET Tiered ";
/// `CORJIT_BADCODE`, a compilation failure the runtime expects.
const REFUSED: u32 = 0x8000_0001;
const COMPILE: u32 = 0;
/// How long a recompilation, and the runtime making its code current, may take.
const RECOMPILATION_TIME: Duration = Duration::from_millis(500);

/// The JIT's own `compileMethod`.
static COMPILE_METHOD: AtomicUsize = AtomicUsize::new(0);

#[derive(Default)]
struct Watch {
    /// Hooks per method handle.
    hooked: HashMap<usize, usize>,
    /// The method the background thread was last asked for, and when.
    recompiled: Option<(usize, Instant)>,
    /// The thread and method of a test compilation, until it has been seen.
    expected: Option<(std::thread::ThreadId, usize)>,
}

static WATCH: Mutex<Option<Watch>> = Mutex::new(None);

/// Whether a test compilation is awaited ([`Watch::expected`] is set), for
/// [`decide`] to read without the lock.
static EXPECTING: AtomicBool = AtomicBool::new(false);

fn with_watch<T>(use_watch: impl FnOnce(&mut Watch) -> T) -> T {
    let mut watch = WATCH.lock().unwrap_or_else(|e| e.into_inner());
    use_watch(watch.get_or_insert_default())
}

/// Refuses recompilations of a method until dropped.
#[derive(Debug)]
pub(super) struct KeepCode {
    method: usize,
}

impl KeepCode {
    /// Starts refusing to recompile `method`, a method handle's value. Waits
    /// for a recompilation that may have started before, so the method's
    /// current code is the code it keeps.
    pub(super) fn of(method: usize) -> Self {
        let recompiled = with_watch(|watch| {
            *watch.hooked.entry(method).or_default() += 1;
            watch.recompiled
        });
        if let Some((last, started)) = recompiled {
            if last == method {
                std::thread::sleep(RECOMPILATION_TIME.saturating_sub(started.elapsed()));
            }
        }
        Self { method }
    }
}

impl Drop for KeepCode {
    fn drop(&mut self) {
        with_watch(|watch| {
            if let Some(hooks) = watch.hooked.get_mut(&self.method) {
                *hooks -= 1;
                if *hooks == 0 {
                    watch.hooked.remove(&self.method);
                }
            }
        });
    }
}

/// Decides one compilation: [`COMPILE`], or the error to answer with.
///
/// Runs on every thread that compiles a method, before the JIT.
extern "C" fn decide(method_info: *const usize) -> u32 {
    // Nearly every compilation is a method's first, on the thread that calls
    // it: nothing to refuse and nothing to note, so nothing is read or locked.
    let on_worker = on_recompilation_thread();
    if !on_worker && !EXPECTING.load(Ordering::SeqCst) {
        return COMPILE;
    }
    // The first compilation through an unknown layout ends up here too.
    if check_readable(method_info as usize, size_of::<usize>()).is_err() {
        return COMPILE;
    }
    let method = unsafe { method_info.read_unaligned() };
    with_watch(|watch| {
        if watch.expected == Some((std::thread::current().id(), method)) {
            watch.expected = None;
            EXPECTING.store(false, Ordering::SeqCst);
        }
        if !on_worker {
            return COMPILE;
        }
        if watch.hooked.contains_key(&method) {
            return REFUSED;
        }
        watch.recompiled = Some((method, Instant::now()));
        COMPILE
    })
}

/// `compileMethod`: asks [`decide`] about the third argument, then jumps to the
/// JIT or returns. The JIT must not be called from a Rust frame: the runtime's
/// C++ exceptions pass through it.
#[cfg(not(windows))]
#[unsafe(naked)]
unsafe extern "C" fn compile_method() {
    std::arch::naked_asm!(
        "push rdi",
        "push rsi",
        "push rdx",
        "push rcx",
        "push r8",
        "push r9",
        "sub rsp, 8",
        "mov rdi, rdx",
        "call {decide}",
        "add rsp, 8",
        "pop r9",
        "pop r8",
        "pop rcx",
        "pop rdx",
        "pop rsi",
        "pop rdi",
        "test eax, eax",
        "jne 2f",
        "jmp qword ptr [rip + {compile_method}]",
        "2:",
        "ret",
        decide = sym decide,
        compile_method = sym COMPILE_METHOD,
    )
}

/// As on other systems. The arguments are kept in the space the caller
/// reserves for them.
#[cfg(windows)]
#[unsafe(naked)]
unsafe extern "C" fn compile_method() {
    std::arch::naked_asm!(
        "mov [rsp + 0x08], rcx",
        "mov [rsp + 0x10], rdx",
        "mov [rsp + 0x18], r8",
        "mov [rsp + 0x20], r9",
        "sub rsp, 0x28",
        "mov rcx, r8",
        "call {decide}",
        "add rsp, 0x28",
        "mov rcx, [rsp + 0x08]",
        "mov rdx, [rsp + 0x10]",
        "mov r8, [rsp + 0x18]",
        "mov r9, [rsp + 0x20]",
        "test eax, eax",
        "jne 2f",
        "jmp qword ptr [rip + {compile_method}]",
        "2:",
        "ret",
        decide = sym decide,
        compile_method = sym COMPILE_METHOD,
    )
}

/// Whether the calling thread is the runtime's recompilation thread, asked of
/// the system once per thread: the runtime names that thread as it starts it.
fn on_recompilation_thread() -> bool {
    thread_local! {
        static ON_RECOMPILATION_THREAD: Cell<Option<bool>> = const { Cell::new(None) };
    }
    ON_RECOMPILATION_THREAD.with(|known| {
        known.get().unwrap_or_else(|| {
            let is_worker = is_recompilation_thread();
            known.set(Some(is_worker));
            is_worker
        })
    })
}

/// Whether the calling thread has the recompilation thread's name.
#[cfg(unix)]
fn is_recompilation_thread() -> bool {
    let mut name = [0u8; 64];
    let status = unsafe {
        libc::pthread_getname_np(libc::pthread_self(), name.as_mut_ptr().cast(), name.len())
    };
    status == 0 && name.starts_with(WORKER_THREAD_NAME.as_bytes())
}

#[cfg(windows)]
fn is_recompilation_thread() -> bool {
    use windows_sys::Win32::{
        Foundation::LocalFree,
        System::Threading::{GetCurrentThread, GetThreadDescription},
    };
    let mut name: *mut u16 = std::ptr::null_mut();
    if unsafe { GetThreadDescription(GetCurrentThread(), &mut name) } < 0 || name.is_null() {
        return false;
    }
    let is_worker = WORKER_THREAD_NAME
        .encode_utf16()
        .enumerate()
        // Stops at the terminator, which matches no character of the name.
        .all(|(index, unit)| unsafe { *name.add(index) } == unit);
    unsafe { LocalFree(name.cast()) };
    is_worker
}

/// Whether the JIT is hooked, or why it isn't, once [`watch_jit`] has tried.
static WATCHED: OnceLock<std::result::Result<(), String>> = OnceLock::new();

/// An error unless recompilations are being refused.
pub(super) fn check_watching() -> Result<()> {
    let why = match WATCHED.get() {
        Some(Ok(())) => return Ok(()),
        Some(Err(why)) => why.as_str(),
        None => "the JIT has not been hooked",
    };
    Err(Error::Other(format!(
        "a method can't be kept from being recompiled: {why}"
    )))
}

/// Hooks the JIT, once per process. `compile_test_method` must pass the handle's
/// value of a method that was never compiled to its argument, then compile it on
/// the calling thread; not seeing that compilation undoes the hook. Failing is
/// not an error for the caller: hooks work without it.
pub(super) fn watch_jit(
    major: u16,
    compile_test_method: impl FnOnce(&dyn Fn(usize)) -> Result<()>,
) {
    static INSTALLING: Mutex<()> = Mutex::new(());
    if WATCHED.get().is_some() {
        return;
    }
    let _installing = INSTALLING.lock().unwrap_or_else(|e| e.into_inner());
    if WATCHED.get().is_some() {
        return;
    }
    let installed = install(major, compile_test_method);
    if let Err(error) = &installed {
        tracing::warn!(
            "hao-runtime: hooks stop running when their method is recompiled \
             (tiered compilation): {error}"
        );
    }
    let _ = WATCHED.set(installed.map_err(|error| error.to_string()));
}

fn install(
    major: u16,
    compile_test_method: impl FnOnce(&dyn Fn(usize)) -> Result<()>,
) -> Result<()> {
    if major < FIRST_VERSION {
        return Err(Error::Other(format!(
            "the JIT interface of .NET {major} is not known"
        )));
    }
    let library = if cfg!(windows) {
        "clrjit.dll"
    } else if cfg!(target_os = "macos") {
        "libclrjit.dylib"
    } else {
        "libclrjit.so"
    };
    let load_error = |e| Error::Library(library.into(), e);
    let jit = native::Library::loaded(library).map_err(load_error)?;
    let get_jit = unsafe { jit.get::<unsafe extern "C" fn() -> *const c_void>(c"getJit") }
        .map_err(load_error)?;
    let compiler = unsafe { get_jit() };
    check_readable(compiler as usize, size_of::<usize>())?;
    let compiler = NonNull::new(compiler.cast_mut())
        .ok_or_else(|| Error::Other("getJit returned no compiler".into()))?;
    let destination = NonNull::new(compile_method as *const () as *mut c_void)
        .expect("a function's address is never null");

    // SAFETY: `compiler` is the JIT's `ICorJitCompiler`, whose first virtual
    // method has `compile_method`'s signature in the versions checked above.
    let mut hook = unsafe { hooking::SlotHook::vtable(compiler, 0, destination) }
        .map_err(|e| Error::Other(format!("hooking the JIT: {e:?}")))?;
    COMPILE_METHOD.store(hook.original_function().as_ptr() as usize, Ordering::SeqCst);
    unsafe { hook.apply_hook() }.map_err(|e| Error::Other(format!("hooking the JIT: {e:?}")))?;

    let expect = |method| {
        with_watch(|watch| {
            watch.expected = Some((std::thread::current().id(), method));
            EXPECTING.store(true, Ordering::SeqCst);
        });
    };
    let compiled = compile_test_method(&expect);
    let seen = with_watch(|watch| {
        EXPECTING.store(false, Ordering::SeqCst);
        watch.expected.take().is_none()
    });
    if compiled.is_err() || !seen {
        // Another thread can be inside the replaced function; its code and
        // `COMPILE_METHOD` stay.
        unsafe { hook.remove_hook() }
            .map_err(|e| Error::Other(format!("unhooking the JIT: {e:?}")))?;
        compiled?;
        return Err(Error::Other(
            "a test compilation did not go through the hooked JIT".into(),
        ));
    }
    // Applied, it stays for the life of the process.
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decide_for(method: usize) -> u32 {
        decide(&method)
    }

    #[test]
    fn only_the_recompilation_thread_is_refused() {
        // Handles no real method has.
        let (hooked, other) = (0x10, 0x20);
        let first = KeepCode::of(hooked);
        let second = KeepCode::of(hooked);
        assert_eq!(decide_for(hooked), COMPILE);
        let on_thread = |name: &str, method: usize| {
            std::thread::Builder::new()
                .name(name.into())
                .spawn(move || decide_for(method))
                .unwrap()
                .join()
                .unwrap()
        };
        // Longer than Linux keeps.
        let on_worker = |method| on_thread(".NET Tiered Compilation Worker", method);
        assert_eq!(on_worker(hooked), REFUSED);
        assert_eq!(on_worker(other), COMPILE);
        assert_eq!(on_thread(".NET Tiered JIT", hooked), REFUSED, ".NET 11");
        assert_eq!(on_thread(".NET TP Worker", hooked), COMPILE);
        drop(first);
        assert_eq!(on_worker(hooked), REFUSED, "still hooked once");
        drop(second);
        assert_eq!(on_worker(hooked), COMPILE);
    }

    #[test]
    fn a_compilation_off_the_recompilation_thread_waits_for_nothing() {
        let held = WATCH.lock().unwrap_or_else(|e| e.into_inner());
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || sender.send(decide_for(0x30)));
        let decided = receiver.recv_timeout(Duration::from_secs(5));
        drop(held);
        assert_eq!(decided, Ok(COMPILE), "the compilation waited for the lock");
    }

    #[test]
    fn an_unknown_runtime_version_is_left_alone() {
        let error = install(7, |_| unreachable!("nothing was hooked")).unwrap_err();
        assert!(error.to_string().contains("not known"), "{error}");
    }

    #[test]
    fn an_unreadable_method_is_left_to_the_jit() {
        assert_eq!(decide(std::ptr::null()), COMPILE);
        assert_eq!(decide(std::ptr::dangling()), COMPILE);
    }
}
