//! `Godot.Camera2D` — zoom, offset, make current.

use hao_runtime::{Result, Runtime};

use crate::math::Vector2;

use super::GodotType;

crate::binding::binding_class! {
    Camera2DMethod on GodotType::Camera2D;
    instance make_current = "MakeCurrent" () -> void;
    instance is_current   = "IsCurrent"   () -> bool;
    instance get_zoom     = "get_Zoom"    () -> { GodotType::Vector2 };
    instance set_zoom     = "set_Zoom"    ({ GodotType::Vector2 }) -> void;
    instance get_offset   = "get_Offset"  () -> { GodotType::Vector2 };
    instance set_offset   = "set_Offset"  ({ GodotType::Vector2 }) -> void;
}

/// Make this the active camera of its viewport.
pub fn make_current(rt: &Runtime, instance: usize) -> Result<()> {
    MAKE_CURRENT.call1(rt, instance as u64)?;
    Ok(())
}

/// Whether this is the active camera of its viewport.
pub fn is_current(rt: &Runtime, instance: usize) -> Result<bool> {
    Ok(IS_CURRENT.call1(rt, instance as u64)? != 0)
}

/// Zoom factor per axis; larger values zoom in.
pub fn get_zoom(rt: &Runtime, instance: usize) -> Result<Vector2> {
    GET_ZOOM.call_f32x2(rt, instance as u64).map(Vector2::from)
}

/// Set the zoom factor per axis.
pub fn set_zoom(rt: &Runtime, instance: usize, zoom: Vector2) -> Result<()> {
    SET_ZOOM.call_with_f32x2(rt, instance as u64, zoom.into())
}

/// Camera offset from its position.
pub fn get_offset(rt: &Runtime, instance: usize) -> Result<Vector2> {
    GET_OFFSET
        .call_f32x2(rt, instance as u64)
        .map(Vector2::from)
}

/// Set the camera offset from its position.
pub fn set_offset(rt: &Runtime, instance: usize, offset: Vector2) -> Result<()> {
    SET_OFFSET.call_with_f32x2(rt, instance as u64, offset.into())
}
