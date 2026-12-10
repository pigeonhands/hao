//! `Godot.Texture2D` — image extraction.

use std::ffi::c_void;

use hao_runtime::{Result, Runtime};

use super::GodotType;

/// `Godot.Texture2D`'s bound methods, with signatures from GodotSharp's
/// metadata (see [`GodotType`](super::GodotType)).
#[allow(clippy::enum_variant_names)]
#[derive(hao::MethodRegistry)]
#[registry(on = GodotType::Texture2D)]
enum Texture2DMethod {
    #[sig(instance "GetImage" () -> { GodotType::Image })]
    GetImage,
    #[sig(instance "GetWidth" () -> i32)]
    GetWidth,
    #[sig(instance "GetHeight" () -> i32)]
    GetHeight,
}

/// `Godot.Resource`'s bound methods, with signatures from GodotSharp's
/// metadata (see [`GodotType`](super::GodotType)).
#[allow(clippy::enum_variant_names)]
#[derive(hao::MethodRegistry)]
#[registry(on = GodotType::Resource)]
enum ResourceMethod {
    #[sig(instance "GetRid" () -> { GodotType::Rid })]
    GetRid,
}

crate::bindings! {
    GET_IMAGE: Texture2DMethod::GetImage;
    GET_WIDTH: Texture2DMethod::GetWidth;
    GET_HEIGHT: Texture2DMethod::GetHeight;
    GET_RID: ResourceMethod::GetRid;
}

/// Resolve this module's bindings now, so later calls don't do the lookup
/// (which must not run on the game thread).
pub fn resolve_all(rt: &Runtime) -> Result<()> {
    GET_IMAGE.resolve(rt)?;
    GET_WIDTH.resolve(rt)?;
    GET_HEIGHT.resolve(rt)?;
    GET_RID.resolve(rt)?;
    Ok(())
}

/// Read the texture back into a new managed `Image` (a GPU readback for
/// most textures).
pub fn get_image(rt: &Runtime, instance: usize) -> Result<*const c_void> {
    GET_IMAGE.call_ptr(rt, &[instance as u64])
}

/// Width in pixels.
pub fn get_width(rt: &Runtime, instance: usize) -> Result<u64> {
    GET_WIDTH.call1(rt, instance as u64)
}

/// Height in pixels.
pub fn get_height(rt: &Runtime, instance: usize) -> Result<u64> {
    GET_HEIGHT.call1(rt, instance as u64)
}

/// Returns the texture's RID (a Godot resource identifier, as a raw u64).
pub fn get_rid(rt: &Runtime, instance: usize) -> Result<u64> {
    GET_RID.call1(rt, instance as u64)
}
