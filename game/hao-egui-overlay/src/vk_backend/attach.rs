//! Attach-time Vulkan overlay.
//!
//! When the stub is injected into an already-running game (not `LD_PRELOAD`),
//! the game has already resolved its Vulkan entry points, so the parent
//! module's `dlsym` interception never fires. Instead we inline-hook the live
//! `vkCreateSwapchainKHR` / `vkDestroySwapchainKHR` / `vkQueuePresentKHR`.
//!
//! `vkCreateInstance`/`vkCreateDevice` already ran (and nothing per-frame
//! carries the `VkInstance`/`VkPhysicalDevice`), so we recover them — needed for
//! memory-type selection when allocating egui's buffers — by creating our own
//! throwaway instance and enumerating the GPU. Memory-type indices are a GPU
//! property, so they are valid for the game's device. The game's `VkDevice` is
//! captured from the swapchain hook and the queue derived from it. The first
//! present returns `VK_ERROR_OUT_OF_DATE_KHR` to force the game to recreate its
//! swapchain so the swapchain hook fires.

use std::ffi::{c_void, CStr};
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};
use std::sync::Mutex;

use ash::vk;

use super::{DeviceState, VkOverlay, DEVICE_MAP, STATE};

// The relocated original of each hooked function, captured at install time via
// `Hook::original_function`. We store these rather than calling the thread-local
// `hooking::original_function_ptr()` inside the detour: that accessor reads the
// trampoline's r10/r11 and must run before anything else touches those
// registers, which a Rust detour (logging, prologue) cannot guarantee.
static REAL_PRESENT: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static REAL_CREATE_SWAPCHAIN: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static REAL_DESTROY_SWAPCHAIN: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static REAL_ACQUIRE: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

/// Our throwaway instance + the enumerated GPU, held until the swapchain hook
/// moves the instance into the captured [`DeviceState`]. The `*_addr` fields are
/// the live ICD/layer addresses of the hooked functions (resolved via a probe
/// device in [`setup_own`]), shared process-wide with the game's device.
struct OwnVk {
    instance: ash::Instance,
    physical_device: vk::PhysicalDevice,
    queue_family: u32,
    present_addr: *mut u8,
    create_swapchain_addr: *mut u8,
    destroy_swapchain_addr: *mut u8,
    acquire_addr: *mut u8,
}
unsafe impl Send for OwnVk {}

static OWN: Mutex<Option<OwnVk>> = Mutex::new(None);

/// If Vulkan is already loaded, set up attach-time inline hooks and return
/// `true`; otherwise return `false` so the caller falls back to load-time
/// `dlsym` interception.
pub(crate) fn try_init() -> bool {
    if !vulkan_loaded() {
        return false;
    }
    let own = match setup_own() {
        Ok(own) => own,
        Err(e) => {
            tracing::error!("hao-egui-overlay: vk attach setup failed: {e}");
            return false;
        }
    };
    install_hooks(&own);
    *OWN.lock().unwrap() = Some(own);
    tracing::info!("hao-egui-overlay: Vulkan already loaded — inline attach hooks installed");
    true
}

#[cfg(unix)]
fn vulkan_loaded() -> bool {
    for name in [c"libvulkan.so.1", c"libvulkan.so"] {
        let handle = unsafe { libc::dlopen(name.as_ptr(), libc::RTLD_NOLOAD | libc::RTLD_NOW) };
        if !handle.is_null() {
            return true;
        }
    }
    false
}

#[cfg(windows)]
fn vulkan_loaded() -> bool {
    unsafe extern "system" {
        fn GetModuleHandleW(name: *const u16) -> *mut c_void;
    }
    let name: Vec<u16> = "vulkan-1.dll"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    !unsafe { GetModuleHandleW(name.as_ptr()) }.is_null()
}

fn setup_own() -> Result<OwnVk, String> {
    let entry = unsafe { ash::Entry::load() }.map_err(|e| format!("load libvulkan: {e}"))?;
    let app = vk::ApplicationInfo::default().api_version(vk::make_api_version(0, 1, 1, 0));
    // VK_KHR_surface is required at instance level before a device may enable
    // VK_KHR_swapchain (which we need so vkGetDeviceProcAddr yields the WSI
    // functions below).
    let inst_exts = [ash::khr::surface::NAME.as_ptr()];
    let ci = vk::InstanceCreateInfo::default()
        .application_info(&app)
        .enabled_extension_names(&inst_exts);
    let instance =
        unsafe { entry.create_instance(&ci, None) }.map_err(|e| format!("create_instance: {e}"))?;
    // The game keeps libvulkan mapped; keep our loader handle too (never
    // dlclose) so the instance's function pointers stay valid.
    std::mem::forget(entry);

    let devices = unsafe { instance.enumerate_physical_devices() }
        .map_err(|e| format!("enumerate_physical_devices: {e}"))?;
    // Prefer a discrete GPU, else the first device. Single-GPU systems are
    // unambiguous; multi-GPU would need to match the game's chosen device.
    let physical_device = devices
        .iter()
        .copied()
        .find(|&pd| {
            unsafe { instance.get_physical_device_properties(pd) }.device_type
                == vk::PhysicalDeviceType::DISCRETE_GPU
        })
        .or_else(|| devices.first().copied())
        .ok_or("no Vulkan physical device")?;

    let qprops = unsafe { instance.get_physical_device_queue_family_properties(physical_device) };
    let queue_family = qprops
        .iter()
        .position(|p| p.queue_flags.contains(vk::QueueFlags::GRAPHICS))
        .unwrap_or(0) as u32;

    // A throwaway logical device purely so vkGetDeviceProcAddr yields the live
    // (ICD/layer) addresses of the WSI functions — which are NOT exported
    // symbols, so a name lookup can't find them. The addresses are shared
    // process-wide, so hooking them catches the game's device's calls too.
    let priorities = [1.0f32];
    let queue_ci = [vk::DeviceQueueCreateInfo::default()
        .queue_family_index(queue_family)
        .queue_priorities(&priorities)];
    let dev_exts = [ash::khr::swapchain::NAME.as_ptr()];
    let device_ci = vk::DeviceCreateInfo::default()
        .queue_create_infos(&queue_ci)
        .enabled_extension_names(&dev_exts);
    let probe = unsafe { instance.create_device(physical_device, &device_ci, None) }
        .map_err(|e| format!("create_device (probe): {e}"))?;

    let get_dev_proc = instance.fp_v1_0().get_device_proc_addr;
    let resolve = |name: &CStr| -> Result<*mut u8, String> {
        match unsafe { get_dev_proc(probe.handle(), name.as_ptr()) } {
            Some(f) => Ok(f as usize as *mut u8),
            None => Err(format!("vkGetDeviceProcAddr null for {name:?}")),
        }
    };
    let present_addr = resolve(c"vkQueuePresentKHR")?;
    let create_swapchain_addr = resolve(c"vkCreateSwapchainKHR")?;
    let destroy_swapchain_addr = resolve(c"vkDestroySwapchainKHR")?;
    let acquire_addr = resolve(c"vkAcquireNextImageKHR")?;
    // `probe` falls out of scope here but is intentionally never destroyed
    // (ash::Device has no Drop): the resolved code addresses stay valid.

    Ok(OwnVk {
        instance,
        physical_device,
        queue_family,
        present_addr,
        create_swapchain_addr,
        destroy_swapchain_addr,
        acquire_addr,
    })
}

fn install_hooks(own: &OwnVk) {
    unsafe {
        if let Some(orig) = hook(
            "vkCreateSwapchainKHR",
            own.create_swapchain_addr,
            attach_create_swapchain as *mut u8,
        ) {
            REAL_CREATE_SWAPCHAIN.store(orig, Ordering::Release);
        }
        if let Some(orig) = hook(
            "vkDestroySwapchainKHR",
            own.destroy_swapchain_addr,
            attach_destroy_swapchain as *mut u8,
        ) {
            REAL_DESTROY_SWAPCHAIN.store(orig, Ordering::Release);
        }
        if let Some(orig) = hook(
            "vkQueuePresentKHR",
            own.present_addr,
            attach_present as *mut u8,
        ) {
            REAL_PRESENT.store(orig, Ordering::Release);
        }
        if let Some(orig) = hook(
            "vkAcquireNextImageKHR",
            own.acquire_addr,
            attach_acquire as *mut u8,
        ) {
            REAL_ACQUIRE.store(orig, Ordering::Release);
        }
    }
}

/// Apply an inline hook and return its relocated original (to call through).
unsafe fn hook(label: &str, addr: *mut u8, detour: *mut u8) -> Option<*mut c_void> {
    match hooking::Hook::create(addr, detour) {
        Ok(mut h) => {
            if let Err(e) = h.apply_hook() {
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

/// Capture the game's `VkDevice` into [`DEVICE_MAP`] on the first swapchain
/// creation, paired with our enumerated physical device.
unsafe fn ensure_device_state(game_device: vk::Device) {
    let mut map = DEVICE_MAP.lock().unwrap();
    if map.is_some() {
        return;
    }
    let own = OWN.lock().unwrap().take().expect("own vk set in try_init");

    let get_dev_proc = own.instance.fp_v1_0().get_device_proc_addr;
    let ash_device = ash::Device::load_with(
        |name| std::mem::transmute(get_dev_proc(game_device, name.as_ptr())),
        game_device,
    );
    let queue = ash_device.get_device_queue(own.queue_family, 0);
    let swapchain_fn = ash::khr::swapchain::Device::new(&own.instance, &ash_device);

    // The attach detours forward via hooking's trampoline, not these fields, but
    // the struct requires them — fill with the device's real functions.
    let real_queue_present: vk::PFN_vkQueuePresentKHR =
        std::mem::transmute(get_dev_proc(game_device, c"vkQueuePresentKHR".as_ptr()));
    let real_create_swapchain: vk::PFN_vkCreateSwapchainKHR =
        std::mem::transmute(get_dev_proc(game_device, c"vkCreateSwapchainKHR".as_ptr()));
    let real_destroy_swapchain: vk::PFN_vkDestroySwapchainKHR =
        std::mem::transmute(get_dev_proc(game_device, c"vkDestroySwapchainKHR".as_ptr()));

    *map = Some(DeviceState {
        instance: own.instance,
        device: ash_device,
        physical_device: own.physical_device,
        queue,
        queue_family: own.queue_family,
        swapchain_fn,
        real_queue_present,
        real_create_swapchain,
        real_destroy_swapchain,
    });
    tracing::info!("hao-egui-overlay: captured game VkDevice at attach-time");
}

unsafe extern "C" fn attach_create_swapchain(
    device: vk::Device,
    create_info: *const vk::SwapchainCreateInfoKHR,
    allocator: *const vk::AllocationCallbacks,
    swapchain: *mut vk::SwapchainKHR,
) -> vk::Result {
    let original: vk::PFN_vkCreateSwapchainKHR =
        std::mem::transmute(REAL_CREATE_SWAPCHAIN.load(Ordering::Acquire));
    let result = original(device, create_info, allocator, swapchain);
    if result != vk::Result::SUCCESS {
        return result;
    }

    ensure_device_state(device);

    let info = &*create_info;
    let map = DEVICE_MAP.lock().unwrap();
    let ds = map.as_ref().unwrap();
    let images = ds.swapchain_fn.get_swapchain_images(*swapchain).unwrap();
    let mut state = STATE.lock().unwrap();
    if let Some(mut old) = state.take() {
        old.destroy(&ds.device);
    }
    *state = Some(VkOverlay::new(
        ds,
        &images,
        info.image_format,
        info.image_extent,
    ));
    result
}

unsafe extern "C" fn attach_destroy_swapchain(
    device: vk::Device,
    swapchain: vk::SwapchainKHR,
    allocator: *const vk::AllocationCallbacks,
) {
    let original: vk::PFN_vkDestroySwapchainKHR =
        std::mem::transmute(REAL_DESTROY_SWAPCHAIN.load(Ordering::Acquire));
    {
        let map = DEVICE_MAP.lock().unwrap();
        let mut state = STATE.lock().unwrap();
        if let (Some(ds), Some(mut overlay)) = (map.as_ref(), state.take()) {
            overlay.destroy(&ds.device);
        }
    }
    original(device, swapchain, allocator);
}

unsafe extern "C" fn attach_present(
    queue: vk::Queue,
    present_info: *const vk::PresentInfoKHR,
) -> vk::Result {
    let original: vk::PFN_vkQueuePresentKHR =
        std::mem::transmute(REAL_PRESENT.load(Ordering::Acquire));

    // Not captured yet: forward unchanged. The acquire hook drives the swapchain
    // recreation that fires attach_create_swapchain and captures the device.
    if DEVICE_MAP.lock().unwrap().is_none() {
        return original(queue, present_info);
    }

    let map = DEVICE_MAP.lock().unwrap();
    let ds = map.as_ref().unwrap();

    let info = &*present_info;
    let wait_sems = if info.wait_semaphore_count > 0 {
        std::slice::from_raw_parts(info.p_wait_semaphores, info.wait_semaphore_count as usize)
    } else {
        &[]
    };
    let image_indices =
        std::slice::from_raw_parts(info.p_image_indices, info.swapchain_count as usize);

    let mut our_sem = vk::Semaphore::null();
    {
        let mut state = STATE.lock().unwrap();
        if let Some(overlay) = state.as_mut() {
            if info.swapchain_count > 0 {
                our_sem = overlay.render_frame(ds, image_indices[0], wait_sems);
            }
        }
    }

    if our_sem != vk::Semaphore::null() {
        let mut modified = *info;
        modified.wait_semaphore_count = 1;
        modified.p_wait_semaphores = &our_sem;
        return original(queue, &modified);
    }
    original(queue, present_info)
}

/// The auto-trigger: until the device is captured, report the surface out of
/// date so the game rebuilds its swapchain (which fires attach_create_swapchain).
/// Returning it from acquire — before any image/semaphore work — is the standard
/// "recreate" signal and leaves nothing dangling. Once captured, forward.
unsafe extern "C" fn attach_acquire(
    device: vk::Device,
    swapchain: vk::SwapchainKHR,
    timeout: u64,
    semaphore: vk::Semaphore,
    fence: vk::Fence,
    image_index: *mut u32,
) -> vk::Result {
    let original: vk::PFN_vkAcquireNextImageKHR =
        std::mem::transmute(REAL_ACQUIRE.load(Ordering::Acquire));
    if DEVICE_MAP.lock().unwrap().is_none() {
        static LOGGED: AtomicBool = AtomicBool::new(false);
        if !LOGGED.swap(true, Ordering::Relaxed) {
            tracing::info!("hao-egui-overlay: forcing swapchain recreate via acquire");
        }
        return vk::Result::ERROR_OUT_OF_DATE_KHR;
    }
    original(device, swapchain, timeout, semaphore, fence, image_index)
}
