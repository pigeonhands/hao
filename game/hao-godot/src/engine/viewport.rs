//! `Godot.Viewport` — mouse position, cameras, worlds.

use std::ffi::c_void;

use hao_runtime::{Result, Runtime};

use super::GodotType;
use crate::Vector2;

crate::binding::binding_class! {
    ViewportMethod on GodotType::Viewport;
    instance get_mouse_position = "GetMousePosition" () -> { GodotType::Vector2 };
    instance get_visible_rect   = "GetVisibleRect"   () -> { GodotType::Rect2 };
    instance get_camera_2d      = "GetCamera2D"      () -> { GodotType::Camera2D };
    instance get_camera_3d      = "GetCamera3D"      () -> { GodotType::Camera3D };
    instance get_world_2d       = "get_World2D"      () -> { GodotType::World2D };
    instance get_world_3d       = "get_World3D"      () -> { GodotType::World3D };
}

/// The mouse position in this viewport's (window) coordinates.
pub fn get_mouse_position(rt: &Runtime, instance: usize) -> Result<Vector2> {
    GET_MOUSE_POSITION
        .call_f32x2(rt, instance as u64)
        .map(Vector2::from)
}

/// The viewport's active `Camera2D`, or null.
pub fn get_camera_2d(rt: &Runtime, instance: usize) -> Result<*const c_void> {
    GET_CAMERA_2D.call_ptr(rt, &[instance as u64])
}

/// The viewport's active `Camera3D`, or null.
pub fn get_camera_3d(rt: &Runtime, instance: usize) -> Result<*const c_void> {
    GET_CAMERA_3D.call_ptr(rt, &[instance as u64])
}

/// The viewport's `World2D` (its 2D physics space and canvas).
pub fn get_world_2d(rt: &Runtime, instance: usize) -> Result<*const c_void> {
    GET_WORLD_2D.call_ptr(rt, &[instance as u64])
}

/// The viewport's `World3D` (its 3D physics space and scenario).
pub fn get_world_3d(rt: &Runtime, instance: usize) -> Result<*const c_void> {
    GET_WORLD_3D.call_ptr(rt, &[instance as u64])
}
