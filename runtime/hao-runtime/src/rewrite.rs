//! Rewrite a managed assembly's IL with hao before the runtime JITs it.
//!
//! The Godot/CoreCLR modding path: a native mod intercepts the game assembly's
//! load (see [`intercept_assembly`]) and hands CoreCLR a hao-rewritten copy. The
//! rewrite ([`patch_call`]) adds a `[DllImport]`-style P/Invoke to a function the
//! mod exports and calls it from a lifecycle method — so the method the engine
//! already runs each frame on the main thread now also calls back into Rust. No
//! injected assembly, no C#; pure LD_PRELOAD + hao.

use hao::{
    dotnet::{
        entries::{Entry, ImplMap, Method, ModuleRef},
        il::Instruction,
        md::streams::tables_stream::{MethodFlags, MethodImplFlags, PInvokeMapFlags},
        signature::{MethodSig, TypeSig},
    },
    Module,
};

use crate::{Error, Result};

/// Rewrites `assembly` so `type_name::method_name` begins by calling the native
/// function `symbol`, exported from `library` (resolved as a `[DllImport]`).
/// Returns the patched assembly bytes.
///
/// The native function is bound as `static extern void symbol()`, so it takes no
/// arguments and whatever it leaves in the return register is ignored; it runs
/// wherever the engine calls the patched method.
///
/// The call is an ordinary P/Invoke: the runtime switches the thread to
/// preemptive GC mode for its duration, so collections don't wait for the
/// native function and it may call back into managed code the usual way
/// ([`Binding`](crate::Binding) calls, [`Runtime::invoke`](crate::Runtime::invoke)).
/// It must not mark itself with
/// [`CooperativeScope`](crate::gc_mode::CooperativeScope); if it can also run
/// underneath a raw detour, it enters a
/// [`PreemptiveScope`](crate::gc_mode::PreemptiveScope) instead.
pub fn patch_call(
    assembly: &[u8],
    type_name: &str,
    method_name: &str,
    library: &str,
    symbol: &str,
) -> Result<Vec<u8>> {
    let mut module =
        Module::from_bytes(assembly).map_err(|e| Error::Other(format!("reading assembly: {e}")))?;

    let target = module
        .find_method(type_name, method_name)
        .ok_or_else(|| Error::NotFound(format!("{type_name}::{method_name}")))?;
    let declaring = target
        .get()
        .declaring_type
        .upgrade()
        .ok_or_else(|| Error::Other(format!("{type_name} has no declaring type")))?;

    // Add `static extern void symbol()`, forwarded to `library` via P/Invoke.
    let module_ref = Entry::new(ModuleRef {
        name: library.to_string(),
        ..Default::default()
    });
    module.module_refs.push(module_ref.clone());
    let mut pinvoke = Method::public_static(symbol, MethodSig::new_static(TypeSig::VOID, vec![]));
    pinvoke.flags |= MethodFlags::PinvokeImpl;
    // Without this the runtime reads the return register as a status and
    // throws when it is negative.
    pinvoke.impl_flags |= MethodImplFlags::PreserveSig;
    pinvoke.impl_map = Some(ImplMap {
        flags: PInvokeMapFlags::CallConvCdecl | PInvokeMapFlags::NoMangle,
        import_name: symbol.to_string(),
        scope: module_ref,
    });
    let pinvoke = declaring.add_method(pinvoke);

    // Call it first thing in the target method.
    {
        let mut method = target.get_mut();
        let body = method
            .body
            .as_mut()
            .ok_or_else(|| Error::Other(format!("{type_name}::{method_name} has no body")))?;
        body.insert(0, [Instruction::call(pinvoke)]);
    }

    module
        .write()
        .map_err(|e| Error::Other(format!("writing assembly: {e}")))
}

#[cfg(all(unix, target_arch = "x86_64"))]
pub use intercept::{arm as arm_interception, intercept_assembly};

/// Hooks the file loader so that when the runtime opens a target assembly, it
/// gets a rewritten copy instead. The only platform-specific part of the
/// assembly-rewrite path.
#[cfg(all(unix, target_arch = "x86_64"))]
mod intercept {
    use std::{
        cell::Cell,
        collections::HashMap,
        ffi::{c_char, c_int, c_void, CStr, CString, OsStr},
        os::unix::ffi::OsStrExt,
        path::{Path, PathBuf},
        ptr::NonNull,
        sync::{
            atomic::{AtomicBool, Ordering},
            Arc, Mutex, OnceLock, RwLock,
        },
    };

    use crate::Result;

    type PatchFn = Box<dyn Fn(&[u8]) -> Result<Vec<u8>> + Send + Sync>;

    struct Target {
        /// Which files to rewrite: every file with this name (`sts2.dll`), or,
        /// when it has a directory part, the one file at this path.
        file: String,
        patch: PatchFn,
        /// For each file rewritten so far, by canonical path: a
        /// `/proc/self/fd/{fd}` path to its rewritten copy, built on first open
        /// (`None` if the rewrite failed: the original is served).
        patched: Mutex<HashMap<PathBuf, Arc<OnceLock<Option<CString>>>>>,
    }

    impl Target {
        /// Whether an open of `opened` (whose canonical path is `canonical`)
        /// is for a file this target rewrites.
        fn matches(&self, opened: &Path, canonical: &Path) -> bool {
            let file = Path::new(&self.file);
            if file
                .parent()
                .is_some_and(|parent| !parent.as_os_str().is_empty())
            {
                std::fs::canonicalize(file).is_ok_and(|file| file == canonical)
            } else {
                opened.file_name() == Some(file.as_os_str())
            }
        }
    }

    /// Registered targets. Held only to find a target, never while building,
    /// so file I/O from the patch can't deadlock against it.
    static TARGETS: RwLock<Vec<Arc<Target>>> = RwLock::new(Vec::new());
    static HOOKED: AtomicBool = AtomicBool::new(false);

    thread_local! {
        // Set for the whole of a rewrite (reading the original, running the
        // patch, writing the copy), so file opens it makes on this thread pass
        // straight through instead of re-entering the build.
        static BUILDING: Cell<bool> = const { Cell::new(false) };
    }

    /// Marks this thread as building until dropped (even by a panic).
    struct BuildingGuard;

    impl BuildingGuard {
        fn enter() -> Self {
            BUILDING.with(|building| building.set(true));
            Self
        }
    }

    impl Drop for BuildingGuard {
        fn drop(&mut self) {
            BUILDING.with(|building| building.set(false));
        }
    }

    /// Serves a rewritten copy of `file` whenever the runtime opens it. A bare
    /// file name (`Game.dll`) matches every file of that name, each rewritten
    /// from its own bytes; a path matches that one file, however the open spells
    /// it. `patch` receives the original bytes and returns the replacement (see
    /// [`patch_call`](super::patch_call)). Call it from a mod's entry point,
    /// before the runtime loads the assembly.
    ///
    /// ```no_run
    /// use hao_runtime::rewrite::{intercept_assembly, patch_call};
    ///
    /// intercept_assembly("Game.dll", |original| {
    ///     patch_call(original, "Game.Loop", "Tick", "libmymod.so", "my_mod_tick")
    /// });
    /// ```
    ///
    /// The file-open hooks are NOT installed immediately — they are armed by
    /// [`arm`] (called automatically from `coreclr_init_detour` after
    /// `coreclr_initialize` returns). This avoids the open/openat hooks
    /// interfering with `dlopen` during early game startup.
    pub fn intercept_assembly(
        file: &str,
        patch: impl Fn(&[u8]) -> Result<Vec<u8>> + Send + Sync + 'static,
    ) {
        TARGETS
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .push(Arc::new(Target {
                file: file.to_string(),
                patch: Box::new(patch),
                patched: Mutex::new(HashMap::new()),
            }));
    }

    /// Installs the open/openat hooks so registered targets are intercepted.
    /// Called automatically after `coreclr_initialize` returns — the CLR is
    /// loaded but managed assemblies haven't been opened yet.
    pub fn arm() {
        if TARGETS.read().unwrap_or_else(|e| e.into_inner()).is_empty() {
            return;
        }
        install();
    }

    fn install() {
        if HOOKED.swap(true, Ordering::SeqCst) {
            return;
        }
        // Hook libc's file-open entry points. On many systems open==open64 and
        // openat==openat64 (64-bit offsets are the default), so deduplicate by
        // resolved address to avoid double-patching the same function.
        let mut hooked_addrs = Vec::new();
        hook_dedup(
            c"open",
            open_detour::<0> as *const (),
            &OPEN[0],
            &mut hooked_addrs,
        );
        hook_dedup(
            c"open64",
            open_detour::<1> as *const (),
            &OPEN[1],
            &mut hooked_addrs,
        );
        hook_dedup(
            c"openat",
            openat_detour::<0> as *const (),
            &OPENAT[0],
            &mut hooked_addrs,
        );
        hook_dedup(
            c"openat64",
            openat_detour::<1> as *const (),
            &OPENAT[1],
            &mut hooked_addrs,
        );
    }

    type Open = unsafe extern "C" fn(*const c_char, c_int, c_int) -> c_int;
    type Openat = unsafe extern "C" fn(c_int, *const c_char, c_int, c_int) -> c_int;

    /// The originals of `open` and `open64`, each set when it is hooked; the
    /// detour instantiated with a slot's index reads that slot.
    static OPEN: [hooking::Original<Open>; 2] =
        [hooking::Original::new(), hooking::Original::new()];
    /// As [`OPEN`], for `openat` and `openat64`.
    static OPENAT: [hooking::Original<Openat>; 2] =
        [hooking::Original::new(), hooking::Original::new()];

    fn hook_dedup(
        name: &CStr,
        detour: *const (),
        original: &'static dyn hooking::OriginalSlot,
        seen: &mut Vec<usize>,
    ) {
        let Ok(target) = native::Library::find_symbol(None, name) else {
            tracing::debug!("not hooking {name:?}: symbol not found");
            return;
        };
        if seen.contains(&(target.as_ptr() as usize)) {
            tracing::debug!("{name:?} shares address with an already-hooked function, skipping");
            return;
        }
        seen.push(target.as_ptr() as usize);
        let detour = NonNull::new(detour.cast_mut().cast::<c_void>())
            .expect("a function's address is never null");
        match unsafe { hooking::detour_raw(target, detour, Some(original)) } {
            Ok(hook) => hook.leak(),
            Err(e) => tracing::debug!("not hooking {name:?}: {e:?}"),
        }
    }

    /// If `path` names a target assembly, the path of its rewritten copy.
    ///
    /// The common case (a file that isn't a target) allocates nothing and only
    /// takes the targets lock for reading. A target is built once; other
    /// threads opening it meanwhile wait for that build.
    fn redirect(path: *const c_char) -> Option<CString> {
        if path.is_null() || BUILDING.with(Cell::get) {
            return None;
        }
        let path = unsafe { CStr::from_ptr(path) };
        let opened = Path::new(OsStr::from_bytes(path.to_bytes()));
        let targets = TARGETS.read().unwrap_or_else(|e| e.into_inner());
        // Most opens are for a file no target names: decide that from the
        // name alone, without touching the file system.
        let name = opened.file_name()?;
        if !targets
            .iter()
            .any(|target| Path::new(&target.file).file_name() == Some(name))
        {
            return None;
        }
        let canonical = std::fs::canonicalize(opened).unwrap_or_else(|_| opened.to_path_buf());
        let target = targets
            .iter()
            .find(|target| target.matches(opened, &canonical))?
            .clone();
        drop(targets);
        let patched = target
            .patched
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(canonical)
            .or_default()
            .clone();
        patched.get_or_init(|| build(path, &target.patch)).clone()
    }

    /// Reads the original assembly, rewrites it, and serves the copy from an
    /// anonymous in-memory file (`memfd_create`), returning a
    /// `/proc/self/fd/{fd}` path that the CLR can open. A failed or panicking
    /// rewrite is logged and yields `None`, so the original is served.
    fn build(path: &CStr, patch: &PatchFn) -> Option<CString> {
        let _building = BuildingGuard::enter();
        let shown_path = path.to_string_lossy();
        let original = std::fs::read(OsStr::from_bytes(path.to_bytes())).ok()?;
        let patched =
            match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| patch(&original))) {
                Ok(Ok(bytes)) => bytes,
                Ok(Err(e)) => {
                    tracing::error!("rewriting {shown_path} failed: {e}");
                    return None;
                }
                Err(_) => {
                    tracing::error!("rewriting {shown_path} panicked");
                    return None;
                }
            };
        // Close-on-exec: the copy is this process's, not its children's.
        let fd = unsafe { libc::memfd_create(c"hao-rewrite".as_ptr(), libc::MFD_CLOEXEC) };
        if fd < 0 {
            tracing::error!("memfd_create failed for {shown_path}");
            return None;
        }
        let written = unsafe { libc_write(fd, patched.as_ptr() as *const c_void, patched.len()) };
        if written < 0 || written as usize != patched.len() {
            unsafe { libc_close(fd) };
            tracing::error!("write to memfd failed for {shown_path}");
            return None;
        }
        tracing::info!("serving a rewritten {shown_path} from memfd (fd {fd})");
        CString::new(format!("/proc/self/fd/{fd}")).ok()
    }

    unsafe fn libc_write(fd: c_int, buf: *const c_void, count: usize) -> isize {
        unsafe extern "C" {
            fn write(fd: c_int, buf: *const c_void, count: usize) -> isize;
        }
        unsafe { write(fd, buf, count) }
    }

    unsafe fn libc_close(fd: c_int) -> c_int {
        unsafe extern "C" {
            fn close(fd: c_int) -> c_int;
        }
        unsafe { close(fd) }
    }

    extern "C" fn open_detour<const SLOT: usize>(
        path: *const c_char,
        flags: c_int,
        mode: c_int,
    ) -> c_int {
        // Never panic across this `extern "C"` boundary (UB in the game's libc call
        // path). Without the original there is no real open to forward to, so fail.
        let Some(original) = (unsafe { OPEN[SLOT].try_get() }) else {
            return -1;
        };
        match redirect(path) {
            Some(temp) => unsafe { original(temp.as_ptr(), flags, mode) },
            None => unsafe { original(path, flags, mode) },
        }
    }

    extern "C" fn openat_detour<const SLOT: usize>(
        dirfd: c_int,
        path: *const c_char,
        flags: c_int,
        mode: c_int,
    ) -> c_int {
        // See `open_detour`: fail rather than unwind if the original is missing.
        let Some(original) = (unsafe { OPENAT[SLOT].try_get() }) else {
            return -1;
        };
        match redirect(path) {
            Some(temp) => unsafe { original(dirfd, temp.as_ptr(), flags, mode) },
            None => unsafe { original(dirfd, path, flags, mode) },
        }
    }

    #[cfg(test)]
    mod tests {
        use std::{
            ffi::CString,
            sync::{atomic::AtomicUsize, mpsc},
            time::Duration,
        };

        use super::*;

        /// A file under the temp dir with a name no other test registers.
        fn temp_assembly(tag: &str, contents: &[u8]) -> (String, CString) {
            let name = format!("hao-rewrite-{tag}-{}.dll", std::process::id());
            let path = std::env::temp_dir().join(&name);
            std::fs::write(&path, contents).unwrap();
            let path = CString::new(path.to_string_lossy().into_owned()).unwrap();
            (name, path)
        }

        #[test]
        fn an_open_from_inside_the_patch_does_not_deadlock() {
            let (name, path) = temp_assembly("reentrant", b"original");
            let reentrant_path = path.clone();
            let builds = std::sync::Arc::new(AtomicUsize::new(0));
            let counted = builds.clone();
            intercept_assembly(&name, move |original| {
                counted.fetch_add(1, Ordering::SeqCst);
                // Anything the patch does that opens a file (a log write, a
                // read of a sibling assembly) re-enters the open hook.
                assert!(redirect(reentrant_path.as_ptr()).is_none());
                Ok([original, b" patched"].concat())
            });

            let (sender, receiver) = mpsc::channel();
            let opened = path.clone();
            std::thread::spawn(move || {
                let _ = sender.send(redirect(opened.as_ptr()));
            });
            let served = receiver
                .recv_timeout(Duration::from_secs(10))
                .expect("redirect deadlocked")
                .expect("the target is redirected");
            let bytes = std::fs::read(served.to_str().unwrap()).unwrap();
            assert_eq!(bytes, b"original patched");

            // Later opens reuse the rewritten copy.
            assert_eq!(redirect(path.as_ptr()), Some(served));
            assert_eq!(builds.load(Ordering::SeqCst), 1);
            let _ = std::fs::remove_file(path.to_str().unwrap());
        }

        #[test]
        fn files_sharing_a_name_are_each_rewritten_from_their_own_bytes() {
            let name = format!("hao-rewrite-shared-{}.dll", std::process::id());
            let directories = ["first", "second"].map(|directory| {
                let directory = std::env::temp_dir()
                    .join(format!("hao-rewrite-{directory}-{}", std::process::id()));
                std::fs::create_dir_all(&directory).unwrap();
                std::fs::write(
                    directory.join(&name),
                    directory.to_string_lossy().as_bytes(),
                )
                .unwrap();
                directory
            });
            intercept_assembly(&name, |original| Ok([original, b" patched"].concat()));
            for directory in &directories {
                let path = CString::new(directory.join(&name).to_string_lossy().into_owned());
                let served = redirect(path.unwrap().as_ptr()).expect("the target is redirected");
                assert_eq!(
                    std::fs::read(served.to_str().unwrap()).unwrap(),
                    [directory.to_string_lossy().as_bytes(), b" patched"].concat()
                );
            }
            for directory in &directories {
                let _ = std::fs::remove_dir_all(directory);
            }
        }

        #[test]
        fn a_target_given_by_path_matches_that_file_only() {
            let (name, path) = temp_assembly("by-path", b"original");
            let elsewhere =
                std::env::temp_dir().join(format!("hao-rewrite-elsewhere-{}", std::process::id()));
            std::fs::create_dir_all(&elsewhere).unwrap();
            std::fs::write(elsewhere.join(&name), b"other").unwrap();
            intercept_assembly(path.to_str().unwrap(), |original| {
                Ok([original, b" patched"].concat())
            });
            let served = redirect(path.as_ptr()).expect("the named file is redirected");
            assert_eq!(
                std::fs::read(served.to_str().unwrap()).unwrap(),
                b"original patched"
            );
            let other = CString::new(elsewhere.join(&name).to_string_lossy().into_owned()).unwrap();
            assert!(redirect(other.as_ptr()).is_none());
            let _ = std::fs::remove_file(path.to_str().unwrap());
            let _ = std::fs::remove_dir_all(elsewhere);
        }

        #[test]
        fn the_rewritten_copy_is_not_inherited_by_child_processes() {
            let (name, path) = temp_assembly("cloexec", b"original");
            intercept_assembly(&name, |original| Ok(original.to_vec()));
            let served = redirect(path.as_ptr()).expect("the target is redirected");
            let fd: c_int = served
                .to_str()
                .unwrap()
                .rsplit('/')
                .next()
                .unwrap()
                .parse()
                .unwrap();
            let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
            assert!(
                flags >= 0 && flags & libc::FD_CLOEXEC != 0,
                "flags {flags:#x}"
            );
            let _ = std::fs::remove_file(path.to_str().unwrap());
        }

        #[test]
        fn a_panicking_patch_serves_the_original() {
            let (name, path) = temp_assembly("panics", b"original");
            intercept_assembly(&name, |_| panic!("patch failure"));
            assert!(redirect(path.as_ptr()).is_none());
            let _ = std::fs::remove_file(path.to_str().unwrap());
        }

        #[test]
        fn other_files_are_not_redirected() {
            let path = CString::new("/nonexistent/hao-rewrite-unregistered.dll").unwrap();
            assert!(redirect(path.as_ptr()).is_none());
            assert!(redirect(std::ptr::null()).is_none());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hao::dotnet::{
        entries::{TypeDef, Version},
        il::{MethodBody, OpCode},
        md::streams::tables_stream::TypeAttributes,
        module::{ModuleKind, TargetRuntime},
    };

    /// A tiny assembly with `Game.Loop::Tick()` whose body is just `ret`.
    fn sample() -> Vec<u8> {
        let mut module = Module::new("Patchee", ModuleKind::Dll, TargetRuntime::NetCore(9));
        module.add_assembly_ref((
            "System.Runtime",
            Version {
                major: 9,
                ..Default::default()
            },
            &TargetRuntime::NetCore(9).framework_token()[..],
        ));
        let object = module.corlib_type("System.Object").unwrap();
        let ty = module.add_type(TypeDef::new(
            TypeAttributes::Public | TypeAttributes::BeforeFieldInit,
            "Game",
            "Loop",
            Some(object),
        ));
        let tick = ty.add_method(Method::public_static(
            "Tick",
            MethodSig::new_static(TypeSig::VOID, vec![]),
        ));
        tick.get_mut().body = Some(MethodBody {
            instructions: vec![Instruction::ret()],
            ..Default::default()
        });
        module.write().unwrap()
    }

    #[test]
    fn splices_a_pinvoke_call() {
        let patched = patch_call(&sample(), "Game.Loop", "Tick", "libhook.so", "hao_tick").unwrap();
        let reloaded = Module::from_bytes(&patched).unwrap();

        // The P/Invoke method was added, forwarded to our library.
        let pinvoke = reloaded
            .find_method("Game.Loop", "hao_tick")
            .expect("pinvoke method");
        let pinvoke = pinvoke.get();
        let impl_map = pinvoke.impl_map.as_ref().expect("impl map");
        assert_eq!(impl_map.import_name, "hao_tick");
        assert_eq!(impl_map.scope.get().name, "libhook.so");

        // Tick now calls it before anything else.
        let tick = reloaded.find_method("Game.Loop", "Tick").unwrap();
        let tick = tick.get();
        let body = tick.body.as_ref().unwrap();
        assert_eq!(body.instructions[0].opcode, OpCode::Call);
        assert_eq!(body.instructions.last().unwrap().opcode, OpCode::Ret);
    }

    /// A real `GodotSharp.dll` named by `HAO_GODOTSHARP`, or `None` (and a skip
    /// notice) when the variable is unset.
    fn godotsharp() -> Option<Vec<u8>> {
        let Some(path) = std::env::var_os("HAO_GODOTSHARP") else {
            eprintln!("skipping: set HAO_GODOTSHARP to a GodotSharp.dll to run");
            return None;
        };
        Some(std::fs::read(&path).unwrap_or_else(|e| panic!("reading {path:?}: {e}")))
    }

    #[test]
    fn roundtrip_size() {
        let Some(original) = godotsharp() else {
            return;
        };
        let module = Module::from_bytes(&original).unwrap();
        let roundtripped = module.write().unwrap();
        eprintln!(
            "original: {} bytes, roundtripped: {} bytes, ratio: {:.2}x",
            original.len(),
            roundtripped.len(),
            roundtripped.len() as f64 / original.len() as f64
        );
        assert!(
            roundtripped.len() < original.len() * 3 / 2,
            "roundtripped size ({}) is more than 1.5x the original ({})",
            roundtripped.len(),
            original.len()
        );
    }

    #[test]
    fn patches_real_godotsharp() {
        let Some(original) = godotsharp() else {
            return;
        };
        // The library is only named in the P/Invoke, never loaded here.
        let patched = patch_call(
            &original,
            "Godot.SceneTree",
            "InvokeGodotClassMethod",
            "libhao_test_stub.so",
            "hao_godot_tick",
        )
        .expect("patch_call failed");

        let reloaded = Module::from_bytes(&patched).expect("reload failed");
        let pinvoke = reloaded
            .find_method("Godot.SceneTree", "hao_godot_tick")
            .expect("hao_godot_tick not found");
        let p = pinvoke.get();
        eprintln!("flags: {:?}", p.flags);
        let impl_map = p.impl_map.as_ref().expect("NO IMPL_MAP on hao_godot_tick");
        eprintln!(
            "impl_map: import={} scope={}",
            impl_map.import_name,
            impl_map.scope.get().name
        );
        assert_eq!(impl_map.import_name, "hao_godot_tick");
        assert!(
            impl_map.scope.get().name.contains("libhao_test_stub"),
            "scope should reference libhao_test_stub.so, got: {}",
            impl_map.scope.get().name
        );

        eprintln!("module_refs: {}", reloaded.module_refs.len());
        for mr in &reloaded.module_refs {
            eprintln!("  {}", mr.get().name);
        }
    }
}
