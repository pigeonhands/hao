//! `Godot.Viewport` — mouse position, cameras, worlds.

use std::ffi::c_void;

use hao_runtime::{Result, Runtime};

use super::GodotType;
use crate::Vector2;

/// `Godot.Viewport`'s bound methods, with signatures from GodotSharp's
/// metadata (see [`GodotType`](super::GodotType)).
#[allow(clippy::enum_variant_names)]
#[derive(hao::MethodRegistry)]
#[registry(on = GodotType::Viewport)]
enum ViewportMethod {
    #[sig(instance "GetMousePosition" () -> { GodotType::Vector2 })]
    GetMousePosition,
    #[sig(instance "GetVisibleRect" () -> { GodotType::Rect2 })]
    GetVisibleRect,
    #[sig(instance "GetCamera2D" () -> { GodotType::Camera2D })]
    GetCamera2d,
    #[sig(instance "GetCamera3D" () -> { GodotType::Camera3D })]
    GetCamera3d,
    #[sig(instance "get_World2D" () -> { GodotType::World2D })]
    GetWorld2d,
    #[sig(instance "get_World3D" () -> { GodotType::World3D })]
    GetWorld3d,
}

crate::bindings! {
    GET_MOUSE_POSITION: ViewportMethod::GetMousePosition;
    GET_VISIBLE_RECT: ViewportMethod::GetVisibleRect;
    GET_CAMERA_2D: ViewportMethod::GetCamera2d;
    GET_CAMERA_3D: ViewportMethod::GetCamera3d;
    GET_WORLD_2D: ViewportMethod::GetWorld2d;
    GET_WORLD_3D: ViewportMethod::GetWorld3d;
}

/// The mouse position in this viewport's (window) coordinates.
pub fn get_mouse_position(rt: &Runtime, instance: usize) -> Result<Vector2> {
    GET_MOUSE_POSITION.call_vector2(rt, instance as u64)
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
