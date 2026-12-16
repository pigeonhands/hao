//! `Godot.Camera2D` — zoom, offset, make current.

use hao_runtime::{Result, Runtime};

use crate::math::Vector2;

use super::GodotType;

/// `Godot.Camera2D`'s bound methods, with signatures from GodotSharp's
/// metadata (see [`GodotType`](super::GodotType)).
#[allow(clippy::enum_variant_names)]
#[derive(hao::MethodRegistry)]
#[registry(on = GodotType::Camera2D)]
enum Camera2DMethod {
    #[sig(instance "MakeCurrent" () -> void)]
    MakeCurrent,
    #[sig(instance "IsCurrent" () -> bool)]
    IsCurrent,
    #[sig(instance "get_Zoom" () -> { GodotType::Vector2 })]
    GetZoom,
    #[sig(instance "set_Zoom" ({ GodotType::Vector2 }) -> void)]
    SetZoom,
    #[sig(instance "get_Offset" () -> { GodotType::Vector2 })]
    GetOffset,
    #[sig(instance "set_Offset" ({ GodotType::Vector2 }) -> void)]
    SetOffset,
}

crate::bindings! {
    MAKE_CURRENT: Camera2DMethod::MakeCurrent;
    IS_CURRENT: Camera2DMethod::IsCurrent;
    GET_ZOOM: Camera2DMethod::GetZoom;
    SET_ZOOM: Camera2DMethod::SetZoom;
    GET_OFFSET: Camera2DMethod::GetOffset;
    SET_OFFSET: Camera2DMethod::SetOffset;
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
