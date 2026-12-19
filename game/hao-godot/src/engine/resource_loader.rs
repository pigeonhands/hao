//! `Godot.ResourceLoader` — load/exists.

use std::ffi::c_void;

use hao_runtime::{Result, Runtime};

use super::GodotType;

crate::binding::binding_class! {
    ResourceLoaderMethod on GodotType::ResourceLoader;
    static load   = "Load"   (string, string, { GodotType::ResourceLoaderCacheMode }) -> { GodotType::Resource };
    static exists = "Exists" (string, string) -> bool;
}

/// `ResourceLoader.CacheMode.Reuse`, `Load`'s default.
const CACHE_MODE_REUSE: u64 = 1;

/// Load the resource at `path` (a managed `string`, e.g. `res://icon.png`),
/// or null when it can't be loaded.
pub fn load(rt: &Runtime, path: usize) -> Result<*const c_void> {
    // Load(string path, string typeHint = "", CacheMode cacheMode = Reuse);
    // a null typeHint marshals as "".
    LOAD.call_ptr(rt, &[path as u64, 0, CACHE_MODE_REUSE])
}

/// Whether a resource exists at `path` (a managed `string`).
pub fn exists(rt: &Runtime, path: usize) -> Result<bool> {
    // Exists(string path, string typeHint = "")
    Ok(EXISTS.call2(rt, path as u64, 0)? != 0)
}
