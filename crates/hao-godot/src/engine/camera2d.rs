//! `Godot.Camera2D` — zoom, offset, make current.

use hao_runtime::{Result, Runtime};

use crate::math::Vector2;

use super::GodotType;

crate::bindings! {
    MAKE_CURRENT: GodotType::Camera2D, "MakeCurrent" 0;
    IS_CURRENT:   GodotType::Camera2D, "IsCurrent"   0;
    GET_ZOOM:     GodotType::Camera2D, "get_Zoom"    0;
    SET_ZOOM:     GodotType::Camera2D, "set_Zoom"    1;
    GET_OFFSET:   GodotType::Camera2D, "get_Offset"  0;
    SET_OFFSET:   GodotType::Camera2D, "set_Offset"  1;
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
    GET_ZOOM.call_vector2(rt, instance as u64)
}

/// Set the zoom factor per axis.
pub fn set_zoom(rt: &Runtime, instance: usize, zoom: Vector2) -> Result<()> {
    SET_ZOOM.call_with_vector2(rt, instance as u64, zoom)
}

/// Camera offset from its position.
pub fn get_offset(rt: &Runtime, instance: usize) -> Result<Vector2> {
    GET_OFFSET.call_vector2(rt, instance as u64)
}

/// Set the camera offset from its position.
pub fn set_offset(rt: &Runtime, instance: usize, offset: Vector2) -> Result<()> {
    SET_OFFSET.call_with_vector2(rt, instance as u64, offset)
}
