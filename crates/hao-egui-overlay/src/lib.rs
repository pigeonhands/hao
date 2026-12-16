//! Engine-agnostic egui overlay via swapchain/present hooks: OpenGL and Vulkan
//! on Unix, Direct3D11/DXGI on Windows.
//!
//! The available backends are hooked at init; whichever the game activates first
//! is used. The draw callback runs on the render thread each frame.
//!
//! ```no_run
//! hao_egui_overlay::on_frame(|ctx| {
//!     egui::Window::new("My Overlay").show(ctx, |ui| {
//!         ui.label("Hello from the overlay!");
//!     });
//! });
//! hao_egui_overlay::init();
//! ```

#![cfg_attr(docsrs, feature(doc_cfg))]
#![warn(missing_docs)]

pub use egui;

// The OpenGL backend is cross-platform (GLX symbol export on Unix, inline-hooked
// wglSwapBuffers on Windows). The dlsym-interception `hook` is Unix-only.
#[cfg(feature = "opengl")]
pub mod gl_backend;
#[cfg(all(unix, feature = "hooking"))]
mod hook;
pub mod input;
// Vulkan is cross-platform: on Unix it can also hook at load time via dlsym, but
// the attach-time inline hook (the only option on Windows) works on both.
#[cfg(feature = "vulkan")]
pub mod vk_backend;
// The Windows backend inline-hooks the DXGI present path, so it needs `hooking`.
#[cfg(all(windows, feature = "hooking"))]
pub mod dx_backend;

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

static UI_SCALE: AtomicU32 = AtomicU32::new(0);

/// Scale the overlay UI. Values below 1.0 shrink it; above 1.0 enlarge it.
/// Pass 0.0 to reset to the default (1.0).
pub fn set_scale(scale: f32) {
    if scale <= 0.0 {
        UI_SCALE.store(0, Ordering::Relaxed);
    } else {
        UI_SCALE.store(scale.to_bits(), Ordering::Relaxed);
    }
}

/// The current overlay scale set by [`set_scale`]; 1.0 when unset.
pub fn ui_scale() -> f32 {
    let bits = UI_SCALE.load(Ordering::Relaxed);
    if bits == 0 {
        1.0
    } else {
        f32::from_bits(bits)
    }
}

type DrawFn = dyn Fn(&egui::Context) + Send + Sync + 'static;

struct Bridge {
    draw: Arc<DrawFn>,
    visible: AtomicBool,
}

static BRIDGE: Mutex<Option<Bridge>> = Mutex::new(None);

/// Register a draw callback that runs on the render thread each frame.
pub fn on_frame(draw: impl Fn(&egui::Context) + Send + Sync + 'static) {
    *BRIDGE.lock().unwrap() = Some(Bridge {
        draw: Arc::new(draw),
        visible: AtomicBool::new(true),
    });
}

/// Show or hide the overlay. While hidden, the [`on_frame`] callback is not
/// run. Does nothing before a callback is registered.
pub fn set_visible(visible: bool) {
    if let Some(b) = BRIDGE.lock().unwrap().as_ref() {
        b.visible.store(visible, Ordering::Relaxed);
    }
}

/// Whether the overlay is drawing: a callback is registered and it hasn't been
/// hidden with [`set_visible`].
pub fn is_visible() -> bool {
    BRIDGE
        .lock()
        .unwrap()
        .as_ref()
        .is_some_and(|b| b.visible.load(Ordering::Relaxed))
}

/// Install the overlay's present hooks (OpenGL + Vulkan on Unix, Direct3D11/DXGI
/// on Windows). The first renderer the game activates wins.
pub fn init() {
    tracing::info!("hao-egui-overlay: installing hooks");
    #[cfg(unix)]
    {
        // Attach-time injection: the game may already have Vulkan loaded and its
        // entry points resolved, so dlsym interception (below) would never fire.
        // Inline-hook the live swapchain/present functions instead, and skip the
        // load-time hooks entirely when that succeeds.
        #[cfg(all(feature = "vulkan", feature = "hooking"))]
        if vk_backend::attach::try_init() {
            return;
        }
        #[cfg(feature = "hooking")]
        hook::install();
        #[cfg(feature = "opengl")]
        gl_backend::install();
        #[cfg(feature = "vulkan")]
        vk_backend::install();
    }
    // Windows: hook every present path we can; whichever the game drives wins.
    #[cfg(windows)]
    {
        // Vulkan games: inline-hook the live vkQueuePresentKHR (only if the game
        // has already loaded Vulkan).
        #[cfg(all(feature = "vulkan", feature = "hooking"))]
        if vk_backend::attach::try_init() {
            return;
        }
        // D3D10/11/12 games: hook IDXGISwapChain::Present.
        #[cfg(feature = "hooking")]
        dx_backend::install();
        // OpenGL games: inline-hook wglSwapBuffers.
        #[cfg(feature = "opengl")]
        gl_backend::install();
    }
}

pub(crate) fn get_draw() -> Option<Arc<DrawFn>> {
    let guard = BRIDGE.lock().unwrap();
    let bridge = guard.as_ref()?;
    if !bridge.visible.load(Ordering::Relaxed) {
        return None;
    }
    Some(Arc::clone(&bridge.draw))
}
