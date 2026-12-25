//! Lets the game quit while threads this crate attached are still running.
//!
//! `il2cpp_shutdown` asks every attached thread but its caller to stop, and
//! waits for each without a time limit. A thread of the game's own heeds
//! that; a mod's thread, asleep or running native code, never does, and the
//! game hangs as it quits. A thread can only be detached by itself, so
//! nothing the shutdown could do frees it. The game calls `il2cpp_shutdown`
//! last, with its own quit handlers already run and the process about to end:
//! when a mod's thread is still attached, the call is left out.

use std::{
    cell::Cell,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Once,
    },
};

use native::Library;

use crate::{loader::detour_address, original, Error, Result};

/// The threads attached through this crate and not detached again. One that
/// ended without detaching stays counted: the shutdown would wait for it too.
static ATTACHED_THREADS: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    static ATTACHED_HERE: Cell<bool> = const { Cell::new(false) };
}

/// Records that this crate attached the calling thread.
pub(crate) fn thread_attached() {
    if !ATTACHED_HERE.replace(true) {
        ATTACHED_THREADS.fetch_add(1, Ordering::SeqCst);
    }
}

/// Records that the calling thread was detached.
pub(crate) fn thread_detached() {
    if ATTACHED_HERE.replace(false) {
        ATTACHED_THREADS.fetch_sub(1, Ordering::SeqCst);
    }
}

/// How many threads other than the calling one this crate has attached.
fn other_attached_threads() -> usize {
    ATTACHED_THREADS.load(Ordering::SeqCst) - usize::from(ATTACHED_HERE.get())
}

/// Hooks `il2cpp_shutdown` in the game binary, the first time it is called.
/// Without the hook the game still runs, so a failure is only logged.
pub(crate) fn watch(library: &Library) {
    static WATCHED: Once = Once::new();
    WATCHED.call_once(|| {
        if let Err(e) = hook_shutdown(library) {
            tracing::warn!(
                "could not hook il2cpp_shutdown, the game may hang when it quits: {}",
                e
            );
        }
    });
}

fn hook_shutdown(library: &Library) -> Result<()> {
    let shutdown = library
        .get_ptr("il2cpp_shutdown")
        .map_err(|_| Error::NotFound("il2cpp_shutdown in the game binary".into()))?;
    let detour = detour_address(shutdown_detour as *const ());
    // SAFETY: `il2cpp_shutdown` takes and returns nothing, as the detour does.
    let mut hook =
        unsafe { hooking::TrampolineHook::create(shutdown, detour) }.map_err(Error::Hook)?;
    unsafe { hook.apply_hook() }.map_err(Error::Hook)?;
    hook.leak();
    Ok(())
}

extern "C" fn shutdown_detour() {
    let shutdown = original!(extern "C" fn());
    match other_attached_threads() {
        0 => shutdown(),
        threads => tracing::info!(
            threads,
            "the game is quitting with a mod's threads attached: il2cpp_shutdown is left out"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // One test: the count is process-global.
    #[test]
    fn the_shutdown_counts_the_attached_threads_it_would_wait_for() {
        assert_eq!(other_attached_threads(), 0);
        thread_detached(); // not attached: nothing to do
        thread_attached();
        thread_attached();
        // The caller is not waited for.
        assert_eq!(other_attached_threads(), 0);
        std::thread::spawn(|| {
            assert_eq!(other_attached_threads(), 1);
            thread_attached();
            thread_detached();
            assert_eq!(other_attached_threads(), 1);
            thread_attached();
        })
        .join()
        .unwrap();
        // It ended while attached.
        assert_eq!(other_attached_threads(), 1);
        thread_detached();
        assert_eq!(other_attached_threads(), 1);
    }
}
