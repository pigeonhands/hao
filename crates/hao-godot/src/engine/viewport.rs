//! `Godot.Viewport` — mouse position, cameras, worlds.

use std::ffi::c_void;

use hao_runtime::{Result, Runtime};

use super::GodotType;

crate::bindings! {
    GET_MOUSE_POSITION: GodotType::Viewport, "GetMousePosition" 0;
    GET_VISIBLE_RECT:   GodotType::Viewport, "GetVisibleRect"   0;
    GET_CAMERA_2D:      GodotType::Viewport, "GetCamera2D"      0;
    GET_CAMERA_3D:      GodotType::Viewport, "GetCamera3D"      0;
    GET_WORLD_2D:       GodotType::Viewport, "get_World2D"      0;
    GET_WORLD_3D:       GodotType::Viewport, "get_World3D"      0;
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
