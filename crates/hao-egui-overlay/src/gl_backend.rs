//! OpenGL overlay: renders egui via `egui_glow` before the frame is presented.
//!
//! On Unix the game's `glXSwapBuffers` is interposed (an exported symbol); on
//! Windows the live `wglSwapBuffers` (opengl32.dll) is inline-hooked. Both build
//! a `glow::Context` from the platform's GL loader and share the egui-driving
//! and painting below.

use std::ffi::c_void;
use std::sync::{Arc, Mutex};

use crate::input;

struct GlState {
    painter: egui_glow::Painter,
    #[allow(dead_code)] // kept alive for the painter
    gl: Arc<glow::Context>,
    ctx: egui::Context,
    pointer_down: [bool; 2],
    keys_down: [bool; input::KEY_COUNT],
    last_pos: Option<egui::Pos2>,
}

static STATE: Mutex<Option<GlState>> = Mutex::new(None);

/// Build the egui_glow painter from a platform GL-function loader, once.
fn ensure_state(loader: impl Fn(&str) -> *const c_void) {
    let mut guard = STATE.lock().unwrap();
    if guard.is_some() {
        return;
    }
    tracing::info!("hao-egui-overlay: OpenGL backend activated");
    let gl = unsafe { glow::Context::from_loader_function(|name| loader(name)) };
    let gl = Arc::new(gl);
    let painter = egui_glow::Painter::new(Arc::clone(&gl), "", None, false)
        .expect("hao-egui-overlay: failed to create egui_glow::Painter");
    *guard = Some(GlState {
        painter,
        gl,
        ctx: egui::Context::default(),
        pointer_down: [false; 2],
        keys_down: [false; input::KEY_COUNT],
        last_pos: None,
    });
}

/// Run the egui pass and paint it into the current framebuffer of size `w`×`h`.
fn paint_overlay(w: u32, h: u32) {
    let Some(draw) = crate::get_draw() else {
        return;
    };
    let mut guard = STATE.lock().unwrap();
    let Some(state) = guard.as_mut() else {
        return;
    };

    let scale = crate::ui_scale();
    let inv = 1.0 / scale;
    let (pw, ph) = (w as f32 * inv, h as f32 * inv);

    state.ctx.set_pixels_per_point(scale);
    let raw_input = input::gather(
        pw,
        ph,
        inv,
        &mut state.pointer_down,
        &mut state.keys_down,
        &mut state.last_pos,
    );
    let mut output = state.ctx.run_pass(raw_input, |ctx| {
        draw(ctx);
        crate::paint_cursor(ctx);
    });
    let primitives = state.ctx.tessellate(output.shapes, scale);
    state
        .painter
        .paint_and_update_textures([w, h], scale, &primitives, &mut output.textures_delta);
}

// --- Unix: exported glXSwapBuffers (symbol interposition) ---

#[cfg(unix)]
mod unix_gl {
    use super::*;

    type Display = libc::c_void;
    type GLXDrawable = libc::c_ulong;
    type GlXSwapBuffersFn = unsafe extern "C" fn(*mut Display, GLXDrawable);

    static REAL_SWAP: Mutex<Option<GlXSwapBuffersFn>> = Mutex::new(None);

    /// Log that the OpenGL path is ready. The hook itself is the exported
    /// `glXSwapBuffers` symbol, so there is nothing to patch at runtime.
    pub fn install() {
        tracing::info!("hao-egui-overlay: OpenGL hooks ready (via symbol export)");
    }

    fn get_real_swap() -> Option<GlXSwapBuffersFn> {
        let mut guard = REAL_SWAP.lock().ok()?;
        if let Some(f) = *guard {
            return Some(f);
        }
        let sym = unsafe { libc::dlsym(libc::RTLD_NEXT, c"glXSwapBuffers".as_ptr() as _) };
        if sym.is_null() {
            tracing::error!("hao-egui-overlay: could not find real glXSwapBuffers");
            return None;
        }
        let f = unsafe { std::mem::transmute::<*mut libc::c_void, GlXSwapBuffersFn>(sym) };
        *guard = Some(f);
        Some(f)
    }

    fn loader(name: &str) -> *const c_void {
        let c_name = std::ffi::CString::new(name).unwrap();
        let mut sym = unsafe { libc::dlsym(libc::RTLD_DEFAULT, c_name.as_ptr()) };
        if sym.is_null() {
            sym = unsafe { libc::dlsym(libc::RTLD_NEXT, c_name.as_ptr()) };
        }
        sym as *const _
    }

    unsafe fn frame_gl() {
        ensure_state(loader);
        // Query the game's current viewport for the framebuffer size.
        let mut viewport = [0i32; 4];
        let gl_get_integerv: unsafe extern "C" fn(u32, *mut i32) = unsafe {
            std::mem::transmute(libc::dlsym(
                libc::RTLD_DEFAULT,
                c"glGetIntegerv".as_ptr() as _,
            ))
        };
        unsafe {
            gl_get_integerv(0x0BA2 /* GL_VIEWPORT */, viewport.as_mut_ptr())
        };
        let (w, h) = (viewport[2].max(1) as u32, viewport[3].max(1) as u32);
        paint_overlay(w, h);
    }

    /// LD_PRELOAD hook: exported as `glXSwapBuffers` so the game's GL calls come
    /// here. We render egui, then forward to the real swap.
    ///
    /// # Safety
    /// Called by the OpenGL loader; `dpy` and `drawable` must be valid.
    #[no_mangle]
    pub unsafe extern "C" fn glXSwapBuffers(dpy: *mut Display, drawable: GLXDrawable) {
        // Contain any panic: unwinding out of this `extern "C"` frame into the
        // game's GL loop is UB. On a panic we skip the overlay for this frame;
        // the game's buffer swap below must still happen either way.
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe { frame_gl() }));
        if let Some(real) = get_real_swap() {
            unsafe { real(dpy, drawable) };
        }
    }
}

#[cfg(unix)]
pub use unix_gl::{glXSwapBuffers, install};

// --- Windows: inline-hooked wglSwapBuffers ---

#[cfg(windows)]
mod win_gl {
    use super::*;
    #[cfg(feature = "hooking")]
    use std::sync::atomic::{AtomicPtr, Ordering};

    /// `BOOL wglSwapBuffers(HDC)`.
    #[cfg(feature = "hooking")]
    type SwapFn = unsafe extern "system" fn(*mut c_void) -> i32;

    #[cfg(feature = "hooking")]
    static REAL_SWAP: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

    /// Inline-hook opengl32's `wglSwapBuffers`.
    pub fn install() {
        #[cfg(feature = "hooking")]
        {
            match unsafe {
                hooking::Hook::by_name(
                    Some(c"opengl32.dll"),
                    c"wglSwapBuffers",
                    swap_detour as *mut u8,
                )
            } {
                Ok(mut hook) => {
                    if let Err(e) = unsafe { hook.apply_hook() } {
                        tracing::error!(
                            "hao-egui-overlay: applying wglSwapBuffers hook failed: {e:?}"
                        );
                        return;
                    }
                    REAL_SWAP.store(hook.original_function().as_ptr(), Ordering::Release);
                    std::mem::forget(hook);
                    tracing::info!("hao-egui-overlay: wglSwapBuffers hook installed");
                }
                Err(e) => tracing::error!("hao-egui-overlay: hooking wglSwapBuffers failed: {e:?}"),
            }
        }
        #[cfg(not(feature = "hooking"))]
        tracing::warn!("hao-egui-overlay: the Windows OpenGL backend needs the `hooking` feature");
    }

    #[cfg(feature = "hooking")]
    fn loader(name: &str) -> *const c_void {
        unsafe extern "system" {
            fn wglGetProcAddress(name: *const u8) -> *const c_void;
            fn GetModuleHandleW(name: *const u16) -> *mut c_void;
            fn GetProcAddress(module: *mut c_void, name: *const u8) -> *const c_void;
        }
        let c_name = std::ffi::CString::new(name).unwrap();
        let p = unsafe { wglGetProcAddress(c_name.as_ptr().cast()) };
        // wglGetProcAddress returns NULL or 1/2/3/-1 for GL 1.1 core functions,
        // which live in opengl32.dll itself.
        if p.is_null() || p as isize == -1 || (p as usize) <= 3 {
            let module_name: Vec<u16> = "opengl32.dll"
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let module = unsafe { GetModuleHandleW(module_name.as_ptr()) };
            return unsafe { GetProcAddress(module, c_name.as_ptr().cast()) };
        }
        p
    }

    #[cfg(feature = "hooking")]
    fn client_size(hdc: *mut c_void) -> (u32, u32) {
        #[repr(C)]
        struct Rect {
            left: i32,
            top: i32,
            right: i32,
            bottom: i32,
        }
        unsafe extern "system" {
            fn WindowFromDC(hdc: *mut c_void) -> *mut c_void;
            fn GetClientRect(hwnd: *mut c_void, rect: *mut Rect) -> i32;
        }
        let mut rect = Rect {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        let hwnd = unsafe { WindowFromDC(hdc) };
        if !hwnd.is_null() {
            unsafe { GetClientRect(hwnd, &mut rect) };
        }
        (
            (rect.right - rect.left).max(1) as u32,
            (rect.bottom - rect.top).max(1) as u32,
        )
    }

    #[cfg(feature = "hooking")]
    extern "system" fn swap_detour(hdc: *mut c_void) -> i32 {
        // Contain any panic: unwinding into the game's GL loop is UB.
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            ensure_state(loader);
            let (w, h) = client_size(hdc);
            paint_overlay(w, h);
        }));
        let original: SwapFn = unsafe { std::mem::transmute(REAL_SWAP.load(Ordering::Acquire)) };
        unsafe { original(hdc) }
    }
}

#[cfg(windows)]
pub use win_gl::install;
