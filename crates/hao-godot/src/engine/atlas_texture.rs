//! `Godot.AtlasTexture` — sub-region of a larger atlas texture.

use std::ffi::c_void;

use hao_runtime::{Result, Runtime};

use super::GodotType;

/// `Godot.AtlasTexture`'s bound methods, with signatures from GodotSharp's
/// metadata (see [`GodotType`](super::GodotType)).
#[allow(clippy::enum_variant_names)]
#[derive(hao::MethodRegistry)]
#[registry(on = GodotType::AtlasTexture)]
enum AtlasTextureMethod {
    #[sig(instance "get_Atlas" () -> { GodotType::Texture2D })]
    GetAtlas,
    #[sig(instance "get_Region" () -> { GodotType::Rect2 })]
    GetRegion,
}

crate::bindings! {
    GET_ATLAS: AtlasTextureMethod::GetAtlas;
    GET_REGION: AtlasTextureMethod::GetRegion;
}

/// Resolve this module's bindings now, so later calls don't do the lookup
/// (which must not run on the game thread).
pub fn resolve_all(rt: &Runtime) -> Result<()> {
    GET_ATLAS.resolve(rt)?;
    GET_REGION.resolve(rt)?;
    Ok(())
}

/// Returns the managed reference to the underlying atlas `Texture2D`.
pub fn get_atlas(rt: &Runtime, instance: usize) -> Result<*const c_void> {
    GET_ATLAS.call_ptr(rt, &[instance as u64])
}

/// Returns the atlas region as `[x, y, width, height]` floats.
pub fn get_region(rt: &Runtime, instance: usize) -> Result<[f32; 4]> {
    GET_REGION.call_f32x4(rt, &[instance as u64])
}
