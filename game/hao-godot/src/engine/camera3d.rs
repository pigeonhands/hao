//! `Godot.Camera3D` — FOV, near/far, make current.

use hao_runtime::{Result, Runtime};

use super::GodotType;

crate::binding::binding_class! {
    Camera3DMethod on GodotType::Camera3D;
    instance make_current = "MakeCurrent" () -> void;
    instance get_current  = "get_Current" () -> bool;
    instance set_current  = "set_Current" (bool) -> void;
    instance get_fov      = "get_Fov"     () -> f32;
    instance set_fov      = "set_Fov"     (f32) -> void;
    instance get_near     = "get_Near"    () -> f32;
    instance set_near     = "set_Near"    (f32) -> void;
    instance get_far      = "get_Far"     () -> f32;
    instance set_far      = "set_Far"     (f32) -> void;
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
