//! `Godot.ResourceLoader` — load/exists.

use std::ffi::c_void;

use hao_runtime::{Result, Runtime};

use super::GodotType;

/// `Godot.ResourceLoader`'s bound methods, with signatures from GodotSharp's
/// metadata (see [`GodotType`](super::GodotType)).
#[allow(clippy::enum_variant_names)]
#[derive(hao::MethodRegistry)]
#[registry(on = GodotType::ResourceLoader)]
enum ResourceLoaderMethod {
    #[sig(static "Load" (string, string, { GodotType::ResourceLoaderCacheMode }) -> { GodotType::Resource })]
    Load,
    #[sig(static "Exists" (string, string) -> bool)]
    Exists,
}

crate::bindings! {
    LOAD: ResourceLoaderMethod::Load;
    EXISTS: ResourceLoaderMethod::Exists;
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
