//! `Godot.Camera3D` — FOV, near/far, make current.

use hao_runtime::{Result, Runtime};

use super::GodotType;

/// `Godot.Camera3D`'s bound methods, with signatures from GodotSharp's
/// metadata (see [`GodotType`](super::GodotType)).
#[allow(clippy::enum_variant_names)]
#[derive(hao::MethodRegistry)]
#[registry(on = GodotType::Camera3D)]
enum Camera3DMethod {
    #[sig(instance "MakeCurrent" () -> void)]
    MakeCurrent,
    #[sig(instance "get_Current" () -> bool)]
    GetCurrent,
    #[sig(instance "set_Current" (bool) -> void)]
    SetCurrent,
    #[sig(instance "get_Fov" () -> f32)]
    GetFov,
    #[sig(instance "set_Fov" (f32) -> void)]
    SetFov,
    #[sig(instance "get_Near" () -> f32)]
    GetNear,
    #[sig(instance "set_Near" (f32) -> void)]
    SetNear,
    #[sig(instance "get_Far" () -> f32)]
    GetFar,
    #[sig(instance "set_Far" (f32) -> void)]
    SetFar,
}

crate::bindings! {
    MAKE_CURRENT: Camera3DMethod::MakeCurrent;
    GET_CURRENT: Camera3DMethod::GetCurrent;
    SET_CURRENT: Camera3DMethod::SetCurrent;
    GET_FOV: Camera3DMethod::GetFov;
    SET_FOV: Camera3DMethod::SetFov;
    GET_NEAR: Camera3DMethod::GetNear;
    SET_NEAR: Camera3DMethod::SetNear;
    GET_FAR: Camera3DMethod::GetFar;
    SET_FAR: Camera3DMethod::SetFar;
}

/// Make this the active camera of its viewport.
pub fn make_current(rt: &Runtime, instance: usize) -> Result<()> {
    MAKE_CURRENT.call1(rt, instance as u64)?;
    Ok(())
}

/// Whether this is the active camera of its viewport.
pub fn get_current(rt: &Runtime, instance: usize) -> Result<bool> {
    Ok(GET_CURRENT.call1(rt, instance as u64)? != 0)
}

/// Make this camera active (`true`) or give up being active (`false`).
pub fn set_current(rt: &Runtime, instance: usize, current: bool) -> Result<()> {
    SET_CURRENT.call2(rt, instance as u64, current as u64)?;
    Ok(())
}

/// Vertical field of view in degrees.
pub fn get_fov(rt: &Runtime, instance: usize) -> Result<f32> {
    GET_FOV.call_f32(rt, instance as u64)
}

/// Set the vertical field of view in degrees.
pub fn set_fov(rt: &Runtime, instance: usize, fov: f32) -> Result<()> {
    SET_FOV.call_with_f32(rt, instance as u64, fov)
}
