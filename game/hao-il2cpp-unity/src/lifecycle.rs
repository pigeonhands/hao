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

type Callback = Arc<dyn Fn() + Send + Sync>;
type RenderCallback = Arc<dyn Fn(Camera) + Send + Sync>;

static CALLBACKS: Mutex<Vec<Callback>> = Mutex::new(Vec::new());
static HOOKED: Mutex<bool> = Mutex::new(false);
static LAST_FRAME: AtomicI32 = AtomicI32::new(-1);

static RENDER_CALLBACKS: Mutex<Vec<RenderCallback>> = Mutex::new(Vec::new());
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

/// Signals all lifecycle hooks to stop firing. Call from an
/// `Application.quitting` handler or a `dtor` to prevent crashes
/// during engine teardown.
pub fn shutdown() {
    SHUTTING_DOWN.store(true, Ordering::Relaxed);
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
    CALLBACKS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(Arc::new(callback));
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
                let callbacks = CALLBACKS.lock().unwrap_or_else(|e| e.into_inner()).clone();
                for callback in callbacks {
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
    RENDER_CALLBACKS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(Arc::new(callback));
    let mut hooked = RENDER_HOOKED.lock().unwrap_or_else(|e| e.into_inner());
    if !*hooked {
        Camera::fire_on_post_render()?.hook(|camera: Camera, original: Original<_, ()>| {
            original.call((camera,));
            if SHUTTING_DOWN.load(Ordering::Relaxed) {
                return;
            }
            let callbacks = RENDER_CALLBACKS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            for callback in callbacks {
                run_guarded("render callback", || callback(camera));
            }
        })?;
        *hooked = true;
        tracing::debug!("watching for camera renders");
    }
    Ok(())
}
