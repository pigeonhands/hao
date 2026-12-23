//! Running mod code every frame.
//!
//! Callbacks run inside a hook the game calls, so a Rust panic must not unwind
//! out of them into the engine: each callback runs in `catch_unwind`, a panic
//! is logged, and the remaining callbacks still run. The cost of that guard is
//! that a *managed* exception escaping a callback (thrown by a method called
//! with [`Method::call`](hao_il2cpp_runtime::Method::call)) reaches
//! `catch_unwind` as a foreign exception, which aborts the process; call
//! methods that may throw with
//! [`Method::runtime_invoke`](hao_il2cpp_runtime::Method::runtime_invoke),
//! which catches the exception and returns it as an error.

use std::sync::{
    atomic::{AtomicBool, AtomicI32, Ordering},
    Arc, Mutex,
};

use hao_il2cpp_runtime::{Original, Result};

use crate::Camera;

type Callback = dyn Fn() + Send + Sync;
type RenderCallback = dyn Fn(Camera) + Send + Sync;

/// Callbacks that run every frame and are registered rarely: a frame takes
/// the list by its reference count, and registering builds a new list.
pub(crate) struct CallbackList<F: ?Sized>(Mutex<Option<Arc<[Arc<F>]>>>);

impl<F: ?Sized> CallbackList<F> {
    pub(crate) const fn new() -> Self {
        Self(Mutex::new(None))
    }

    pub(crate) fn push(&self, callback: Arc<F>) {
        let mut list = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let longer: Vec<Arc<F>> = list
            .iter()
            .flat_map(|callbacks| callbacks.iter().cloned())
            .chain([callback])
            .collect();
        *list = Some(longer.into());
    }

    /// The callbacks as they are now; `None` when there are none.
    pub(crate) fn snapshot(&self) -> Option<Arc<[Arc<F>]>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

static CALLBACKS: CallbackList<Callback> = CallbackList::new();
static HOOKED: Mutex<bool> = Mutex::new(false);
static LAST_FRAME: AtomicI32 = AtomicI32::new(-1);

static RENDER_CALLBACKS: CallbackList<RenderCallback> = CallbackList::new();
static RENDER_HOOKED: Mutex<bool> = Mutex::new(false);

static SHUTTING_DOWN: AtomicBool = AtomicBool::new(false);

/// Runs `callback`, logging a panic instead of unwinding into the game.
pub(crate) fn run_guarded(what: &str, callback: impl FnOnce()) {
    if let Err(panic) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(callback)) {
        let message = panic
            .downcast_ref::<&str>()
            .copied()
            .or_else(|| panic.downcast_ref::<String>().map(String::as_str))
            .unwrap_or("<non-string panic payload>");
        tracing::error!("{what} panicked: {message}");
    }
}

/// Returns `true` after [`shutdown`] has been called.
pub fn is_shutting_down() -> bool {
    SHUTTING_DOWN.load(Ordering::Relaxed)
}

/// Signals all lifecycle hooks to stop firing, and stops the
/// [`dispatch`](crate::dispatch) queue: nothing more is accepted, and no
/// [`dispatch::call`](crate::dispatch::call) is left waiting. Call from an
/// [`on_quit`](crate::on_quit) callback, an `Application.quitting` handler or
/// a `dtor` to prevent crashes during engine teardown.
pub fn shutdown() {
    SHUTTING_DOWN.store(true, Ordering::Relaxed);
    crate::dispatch::shut_down();
}

/// Runs `callback` once per frame on Unity's main thread, a good place to update
/// an overlay. Panics are caught and logged; a managed exception escaping
/// `callback` aborts the game, so call methods that may throw with
/// [`Method::runtime_invoke`](hao_il2cpp_runtime::Method::runtime_invoke).
///
/// It works by hooking `UnityEngine.Time.frameCount`, which the engine reads
/// every frame, and firing when the frame number changes. A frame where nothing
/// reads `Time.frameCount` is skipped, which in an active game does not happen.
pub fn on_update(callback: impl Fn() + Send + Sync + 'static) -> Result<()> {
    CALLBACKS.push(Arc::new(callback));
    let mut hooked = HOOKED.lock().unwrap_or_else(|e| e.into_inner());
    if !*hooked {
        let frame_count = crate::il2cpp()?
            .class("UnityEngine.CoreModule", "UnityEngine", "Time")?
            .method("get_frameCount", 0)?;
        frame_count.hook(|original: Original<_, i32>| {
            let frame = original.call(());
            if SHUTTING_DOWN.load(Ordering::Relaxed) {
                return frame;
            }
            if LAST_FRAME.swap(frame, Ordering::Relaxed) != frame {
                for callback in CALLBACKS.snapshot().iter().flat_map(|list| list.iter()) {
                    run_guarded("update callback", || callback());
                }
            }
            frame
        })?;
        *hooked = true;
        tracing::debug!("watching for frame updates");
    }
    Ok(())
}

/// Runs `callback` on the render thread after each camera finishes rendering,
/// passing the [`Camera`]. This is where to draw an overlay on top of the game
/// with [`gl`](crate::gl), or to drive an immediate-mode UI such as egui.
///
/// It hooks `Camera.FireOnPostRender`, which Unity invokes from native code per
/// camera render, so the callback runs in the render pipeline whether or not
/// anything subscribed to `Camera.onPostRender`. Games with several cameras call
/// it more than once per frame; compare the passed camera's `name()` if you only
/// want one. Panics are caught and logged; as with [`on_update`], a managed
/// exception escaping `callback` aborts the game.
pub fn on_render(callback: impl Fn(Camera) + Send + Sync + 'static) -> Result<()> {
    RENDER_CALLBACKS.push(Arc::new(callback));
    let mut hooked = RENDER_HOOKED.lock().unwrap_or_else(|e| e.into_inner());
    if !*hooked {
        Camera::fire_on_post_render()?.hook(|camera: Camera, original: Original<_, ()>| {
            original.call((camera,));
            if SHUTTING_DOWN.load(Ordering::Relaxed) {
                return;
            }
            for callback in RENDER_CALLBACKS
                .snapshot()
                .iter()
                .flat_map(|list| list.iter())
            {
                run_guarded("render callback", || callback(camera));
            }
        })?;
        *hooked = true;
        tracing::debug!("watching for camera renders");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn frames_share_one_list_until_a_callback_is_added() {
        let list: CallbackList<Callback> = CallbackList::new();
        assert!(list.snapshot().is_none());
        let runs = Arc::new(AtomicUsize::new(0));
        for _ in 0..2 {
            let runs = runs.clone();
            list.push(Arc::new(move || {
                runs.fetch_add(1, Ordering::SeqCst);
            }));
        }
        let (first_frame, second_frame) = (list.snapshot().unwrap(), list.snapshot().unwrap());
        assert!(Arc::ptr_eq(&first_frame, &second_frame));
        for callback in first_frame.iter() {
            callback();
        }
        assert_eq!(runs.load(Ordering::SeqCst), 2);

        // A callback added during a frame leaves the list that frame runs alone.
        list.push(Arc::new(|| {}));
        assert_eq!(first_frame.len(), 2);
        assert_eq!(list.snapshot().unwrap().len(), 3);
    }
}
