//! Running mod code when the game quits.

use std::{
    cell::Cell,
    sync::{Arc, Mutex},
};

use hao_il2cpp_runtime::{Error, Original, Result};

use crate::lifecycle::{run_guarded, CallbackList};

type QuitCallback = dyn Fn(i32) + Send + Sync;

static CALLBACKS: CallbackList<QuitCallback> = CallbackList::new();
static HOOKED: Mutex<bool> = Mutex::new(false);

thread_local! {
    /// Whether this thread is inside a call of `Application.Quit`.
    static QUITTING: Cell<bool> = const { Cell::new(false) };
}

/// Runs `callback` with the exit code before each call of `Application.Quit`,
/// on the thread that makes it: Unity's main thread, for a call the game
/// makes. The place to end what the mod has running, such as with
/// [`shutdown`](crate::shutdown):
///
/// ```no_run
/// hao_il2cpp_unity::on_init(|_| {
///     hao_il2cpp_unity::on_quit(|exit_code| {
///         println!("the game quits with {exit_code}");
///         hao_il2cpp_unity::shutdown();
///     })
/// });
/// ```
///
/// Every callback runs, in the order they were added, also after one of them
/// has called [`shutdown`](crate::shutdown). Panics are caught and logged; as
/// with [`on_update`](crate::on_update), a managed exception escaping
/// `callback` aborts the game.
///
/// A callback doesn't have to wait for the mod's threads. One that is still
/// attached to the runtime when the game ends doesn't hold it up; see
/// [`Il2Cpp::attach_thread`](hao_il2cpp_runtime::Il2Cpp::attach_thread).
///
/// A game that ends another way, such as by its window being closed, doesn't
/// call `Application.Quit`. And a game can refuse to quit
/// (`Application.wantsToQuit`): it then goes on after the callbacks have
/// run, and they run again at the next call.
///
/// # Errors
/// When `Application.Quit` can't be found or hooked. `callback` isn't kept
/// then.
pub fn on_quit(callback: impl Fn(i32) + Send + Sync + 'static) -> Result<()> {
    let mut hooked = HOOKED.lock().unwrap_or_else(|e| e.into_inner());
    if !*hooked {
        hook_quit()?;
        *hooked = true;
        tracing::debug!("watching for the game quitting");
    }
    CALLBACKS.push(Arc::new(callback));
    Ok(())
}

/// Hooks `Quit(int)` and `Quit()`. The second calls the first with 0, but
/// compiled code may have that call inlined, where no hook sees it. A build
/// has the ones that something in the game uses.
fn hook_quit() -> Result<()> {
    let application =
        crate::il2cpp()?.class("UnityEngine.CoreModule", "UnityEngine", "Application")?;
    let mut found = false;
    for quit in application.methods().filter(|m| m.name() == "Quit") {
        if quit.check_types::<(i32,), ()>().is_ok() {
            quit.hook(|exit_code: i32, original: Original<_, ()>| {
                quit_with(exit_code, || original.call((exit_code,)));
            })?;
            found = true;
        } else if quit.check_types::<(), ()>().is_ok() {
            quit.hook(|original: Original<_, ()>| quit_with(0, || original.call(())))?;
            found = true;
        }
    }
    if found {
        Ok(())
    } else {
        Err(Error::NotFound("UnityEngine.Application::Quit".into()))
    }
}

/// Runs the callbacks, then `quit`. The callbacks have run already for a
/// call made inside another, which is the same quit.
fn quit_with(exit_code: i32, quit: impl FnOnce()) {
    /// Put back also when `quit` throws a managed exception.
    struct Outermost;
    impl Drop for Outermost {
        fn drop(&mut self) {
            QUITTING.set(false);
        }
    }
    if QUITTING.replace(true) {
        return quit();
    }
    let _outermost = Outermost;
    for callback in CALLBACKS.snapshot().iter().flat_map(|list| list.iter()) {
        run_guarded("quit callback", || callback(exit_code));
    }
    quit();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One test: the callbacks are the process's.
    #[test]
    fn each_quit_runs_every_callback_once_and_then_quits() {
        static LOG: Mutex<Vec<String>> = Mutex::new(Vec::new());
        fn log(line: String) {
            LOG.lock().unwrap().push(line);
        }
        CALLBACKS.push(Arc::new(|exit_code| log(format!("first {exit_code}"))));
        CALLBACKS.push(Arc::new(|_| panic!("in the callback")));
        CALLBACKS.push(Arc::new(|exit_code| log(format!("last {exit_code}"))));
        // `Quit()`, which calls `Quit(int)`.
        quit_with(0, || quit_with(0, || log("quit".into())));
        // The game refused, and quits later.
        quit_with(3, || log("quit".into()));
        assert_eq!(
            *LOG.lock().unwrap(),
            ["first 0", "last 0", "quit", "first 3", "last 3", "quit"]
        );
        // A callback that quits itself doesn't come back to the callbacks.
        LOG.lock().unwrap().clear();
        CALLBACKS.push(Arc::new(|_| quit_with(9, || log("inner quit".into()))));
        quit_with(1, || log("quit".into()));
        assert_eq!(
            *LOG.lock().unwrap(),
            ["first 1", "last 1", "inner quit", "quit"]
        );
    }
}
