//! The runtime for code that asks for it whenever it needs it, rather than
//! waiting for it with [`on_init`](crate::on_init).
//!
//! The game binary is in the process a while before the game starts the
//! runtime in it, and a mod's code can run from before either. Until the
//! start, looking up a class or attaching a thread makes the runtime set its
//! collector up early, and the game aborts when it then starts the runtime
//! itself.

use std::path::{Path, PathBuf};

use crate::{find_game_assembly, loader, Error, Il2Cpp, Result};

impl Il2Cpp {
    /// The game's runtime, if the game has started it. Can be called at any
    /// time and from any thread, and until the start touches nothing of the
    /// runtime.
    ///
    /// The first call has the start watched for, as [`on_init`] does, by
    /// hooking the game's `il2cpp_init`, or the system's loader while the
    /// game binary isn't loaded yet. Until that is in place, all there is to
    /// see is the runtime's core library, which is there from part-way
    /// through the start. So call this or [`on_init`] once early on, when
    /// the mod is loaded.
    ///
    /// ```no_run
    /// use hao_il2cpp_runtime::{Error, Il2Cpp};
    ///
    /// fn main() -> hao_il2cpp_runtime::Result<()> {
    ///     let il2cpp = loop {
    ///         match Il2Cpp::started() {
    ///             Ok(il2cpp) => break il2cpp,
    ///             // The game isn't as far yet.
    ///             Err(Error::NotFound(_) | Error::NotStarted) => {
    ///                 std::thread::sleep(std::time::Duration::from_millis(50));
    ///             }
    ///             Err(error) => return Err(error),
    ///         }
    ///     };
    ///     println!("{} assemblies", il2cpp.assemblies().len());
    ///     Ok(())
    /// }
    /// ```
    ///
    /// # Errors
    /// The errors of [`Il2Cpp::loaded`], which is [`Error::NotFound`] while
    /// the game binary isn't loaded, and [`Error::NotStarted`] when it is
    /// and the runtime hasn't started.
    ///
    /// [`on_init`]: crate::on_init
    pub fn started() -> Result<&'static Il2Cpp> {
        let watched = loader::watch_for_the_start();
        let il2cpp = Il2Cpp::loaded()?;
        if loader::has_started_for_sure(il2cpp, watched) {
            Ok(il2cpp)
        } else {
            Err(Error::NotStarted)
        }
    }

    /// [`Il2Cpp::started`], with the calling thread
    /// [attached](Il2Cpp::attach_thread) to the runtime, which running
    /// managed code takes on a thread the game didn't start. Costs next to
    /// nothing on a thread that is attached already.
    ///
    /// ```no_run
    /// use hao_il2cpp_runtime::Il2Cpp;
    ///
    /// // On any thread, any number of times.
    /// fn greeting() -> hao_il2cpp_runtime::Result<Option<String>> {
    ///     Ok(Il2Cpp::started_attached()?.string("Kia ora")?.to_rust())
    /// }
    /// ```
    ///
    /// # Errors
    /// Those of [`Il2Cpp::started`]; the thread is not attached then.
    pub fn started_attached() -> Result<&'static Il2Cpp> {
        let il2cpp = Il2Cpp::started()?;
        il2cpp.attach_thread();
        Ok(il2cpp)
    }
}

/// The game binary beside this process's executable, which is where a game
/// built with Il2Cpp has it. Tells such a game from any other program before
/// the binary is loaded, e.g. for a library that is put into both and is to
/// call [`on_init`](crate::on_init) in the game only.
///
/// ```no_run
/// if hao_il2cpp_runtime::game_assembly_beside_executable().is_some() {
///     hao_il2cpp_runtime::on_init(|_| Ok(()));
/// }
/// ```
///
/// A game can keep its binary elsewhere; [`loaded_game_assembly`] finds it
/// once it is loaded.
///
/// [`loaded_game_assembly`]: crate::loaded_game_assembly
pub fn game_assembly_beside_executable() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .as_deref()
        .and_then(Path::parent)
        .and_then(find_game_assembly)
}
