//! Direct3D11 / DXGI overlay backend (Windows).
//!
//! On Windows the overlay hooks the swap-chain present path rather than
//! intercepting `dlsym` (the Unix approach). `IDXGISwapChain::Present` is the
//! single point every D3D10/11/12 game drives each frame; inline-hooking it (via
//! [`hooking::Hook`], the same mechanism the Vulkan backend uses on Unix) lets
//! the overlay draw whichever D3D version the game uses.
//!
//! The function addresses are read from a throwaway device + swap chain's
//! vtable: `Present` and `ResizeBuffers` are shared process-wide, so hooking the
//! throwaway swap chain's slots catches the game's swap chain too. The egui→D3D11
//! renderer ([`renderer`]) is hand-rolled against the in-tree egui version,
//! mirroring [`crate::vk_backend`], because the published `egui-directx11` crate
//! targets an older egui.

mod renderer;

use std::ffi::c_void;
use std::sync::atomic::{AtomicPtr, Ordering};
use std::sync::Mutex;

use windows::core::{Interface, HRESULT};
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDeviceAndSwapChain, D3D11_CREATE_DEVICE_FLAG, D3D11_SDK_VERSION,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_MODE_DESC, DXGI_RATIONAL, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    IDXGISwapChain, DXGI_SWAP_CHAIN_DESC, DXGI_SWAP_EFFECT_DISCARD, DXGI_USAGE_RENDER_TARGET_OUTPUT,
};
use windows::Win32::UI::WindowsAndMessaging::GetDesktopWindow;

use renderer::Renderer;

/// `IDXGISwapChain::Present(this, SyncInterval, Flags)`.
type PresentFn = unsafe extern "system" fn(*mut c_void, u32, u32) -> HRESULT;
/// `IDXGISwapChain::ResizeBuffers(this, BufferCount, Width, Height, Format, Flags)`.
type ResizeFn = unsafe extern "system" fn(*mut c_void, u32, u32, u32, DXGI_FORMAT, u32) -> HRESULT;

// The relocated originals, captured at install time (see the Vulkan backend's
// note: store the trampoline rather than reading the thread-local
// `hooking::original_function_ptr()` inside the detour).
static REAL_PRESENT: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static REAL_RESIZE: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

/// The lazily-created renderer, built from the game's device on the first frame.
static RENDERER: Mutex<Option<Renderer>> = Mutex::new(None);

/// Install the DXGI present hook so the overlay renders over the game's frames.
pub fn install() {
    match setup() {
        Ok(()) => tracing::info!("hao-egui-overlay: DXGI present hook installed"),
        Err(e) => tracing::error!("hao-egui-overlay: DXGI hook setup failed: {e}"),
    }
}

fn setup() -> windows::core::Result<()> {
    // A throwaway device + swap chain whose vtable gives the live Present /
    // ResizeBuffers addresses — shared process-wide, so the game's swap chain
    // calls route through the same code we hook.
    let desc = DXGI_SWAP_CHAIN_DESC {
        BufferDesc: DXGI_MODE_DESC {
            Width: 0,
            Height: 0,
            RefreshRate: DXGI_RATIONAL {
                Numerator: 60,
                Denominator: 1,
            },
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            ..Default::default()
        },
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
        BufferCount: 1,
        OutputWindow: unsafe { GetDesktopWindow() },
        Windowed: true.into(),
        SwapEffect: DXGI_SWAP_EFFECT_DISCARD,
        Flags: 0,
    };

    let levels = [D3D_FEATURE_LEVEL_11_0];
    let mut swapchain: Option<IDXGISwapChain> = None;
    unsafe {
        D3D11CreateDeviceAndSwapChain(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_FLAG(0),
            Some(&levels),
            D3D11_SDK_VERSION,
            Some(&desc),
            Some(&mut swapchain),
            None,
            None,
            None,
        )?;
    }
    let swapchain = swapchain.expect("D3D11CreateDeviceAndSwapChain returned no swap chain");

    // Read Present (vtable slot 8) and ResizeBuffers (slot 13) from the live
    // vtable via the generated interface layout.
    let vtable = swapchain.vtable();
    let present_addr = vtable.Present as usize as *mut u8;
    let resize_addr = vtable.ResizeBuffers as usize as *mut u8;

    unsafe {
        if let Some(orig) = hook("Present", present_addr, present_detour as *mut u8) {
            REAL_PRESENT.store(orig, Ordering::Release);
        }
        if let Some(orig) = hook("ResizeBuffers", resize_addr, resize_detour as *mut u8) {
            REAL_RESIZE.store(orig, Ordering::Release);
        }
    }
    Ok(())
}

/// Apply an inline hook and return its relocated original (to call through).
unsafe fn hook(label: &str, addr: *mut u8, detour: *mut u8) -> Option<*mut c_void> {
    match unsafe { hooking::Hook::create(addr, detour) } {
        Ok(mut h) => {
            if let Err(e) = unsafe { h.apply_hook() } {
                tracing::error!("hao-egui-overlay: applying {label} hook failed: {e:?}");
                return None;
            }
            let original = h.original_function().as_ptr();
            // Keep the trampoline + relocated original alive for the process.
            std::mem::forget(h);
            Some(original)
        }
        Err(e) => {
            tracing::error!("hao-egui-overlay: hooking {label} failed: {e:?}");
            None
        }
    }
}

unsafe extern "system" fn present_detour(this: *mut c_void, sync: u32, flags: u32) -> HRESULT {
    // Borrow the swap chain without changing its refcount.
    if let Some(swapchain) = unsafe { IDXGISwapChain::from_raw_borrowed(&this) } {
        if let Err(e) = render(swapchain) {
            tracing::debug!("hao-egui-overlay: frame render failed: {e}");
        }
    }
    let original: PresentFn = unsafe { std::mem::transmute(REAL_PRESENT.load(Ordering::Acquire)) };
    unsafe { original(this, sync, flags) }
}

unsafe extern "system" fn resize_detour(
    this: *mut c_void,
    buffer_count: u32,
    width: u32,
    height: u32,
    format: DXGI_FORMAT,
    flags: u32,
) -> HRESULT {
    // The back buffers are about to change; drop the cached render-target view so
    // the next present rebuilds it against the new buffers.
    if let Some(r) = RENDERER.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        r.invalidate_target();
    }
    let original: ResizeFn = unsafe { std::mem::transmute(REAL_RESIZE.load(Ordering::Acquire)) };
    unsafe { original(this, buffer_count, width, height, format, flags) }
}

fn render(swapchain: &IDXGISwapChain) -> windows::core::Result<()> {
    let mut guard = RENDERER.lock().unwrap_or_else(|e| e.into_inner());
    if guard.is_none() {
        *guard = Some(Renderer::new(swapchain)?);
    }
    guard.as_mut().unwrap().render(swapchain)
}
