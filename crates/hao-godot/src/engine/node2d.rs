//! `Godot.Node2D` — position, rotation, scale (local + global).

use hao_runtime::{Result, Runtime};

use crate::math::Vector2;

use super::GodotType;

/// `Godot.Node2D`'s bound methods, with signatures from GodotSharp's
/// metadata (see [`GodotType`](super::GodotType)).
#[allow(clippy::enum_variant_names)]
#[derive(hao::MethodRegistry)]
#[registry(on = GodotType::Node2D)]
enum Node2DMethod {
    #[sig(instance "get_Position" () -> { GodotType::Vector2 })]
    GetPosition,
    #[sig(instance "set_Position" ({ GodotType::Vector2 }) -> void)]
    SetPosition,
    #[sig(instance "get_Rotation" () -> f32)]
    GetRotation,
    #[sig(instance "set_Rotation" (f32) -> void)]
    SetRotation,
    #[sig(instance "get_Scale" () -> { GodotType::Vector2 })]
    GetScale,
    #[sig(instance "set_Scale" ({ GodotType::Vector2 }) -> void)]
    SetScale,
    #[sig(instance "get_GlobalPosition" () -> { GodotType::Vector2 })]
    GetGlobalPosition,
    #[sig(instance "set_GlobalPosition" ({ GodotType::Vector2 }) -> void)]
    SetGlobalPosition,
    #[sig(instance "get_GlobalRotation" () -> f32)]
    GetGlobalRotation,
    #[sig(instance "set_GlobalRotation" (f32) -> void)]
    SetGlobalRotation,
}

crate::bindings! {
    GET_POSITION: Node2DMethod::GetPosition;
    SET_POSITION: Node2DMethod::SetPosition;
    GET_ROTATION: Node2DMethod::GetRotation;
    SET_ROTATION: Node2DMethod::SetRotation;
    GET_SCALE: Node2DMethod::GetScale;
    SET_SCALE: Node2DMethod::SetScale;
    GET_GLOBAL_POSITION: Node2DMethod::GetGlobalPosition;
    SET_GLOBAL_POSITION: Node2DMethod::SetGlobalPosition;
    GET_GLOBAL_ROTATION: Node2DMethod::GetGlobalRotation;
    SET_GLOBAL_ROTATION: Node2DMethod::SetGlobalRotation;
}

/// Position relative to the parent.
pub fn get_position(rt: &Runtime, instance: usize) -> Result<Vector2> {
    GET_POSITION.call_vector2(rt, instance as u64)
}

/// Set the position relative to the parent.
pub fn set_position(rt: &Runtime, instance: usize, pos: Vector2) -> Result<()> {
    SET_POSITION.call_with_vector2(rt, instance as u64, pos)
}

/// Rotation relative to the parent, in radians.
pub fn get_rotation(rt: &Runtime, instance: usize) -> Result<f32> {
    GET_ROTATION.call_f32(rt, instance as u64)
}

/// Set the rotation relative to the parent, in radians.
pub fn set_rotation(rt: &Runtime, instance: usize, radians: f32) -> Result<()> {
    SET_ROTATION.call_with_f32(rt, instance as u64, radians)
}

/// Position in the canvas.
pub fn get_global_position(rt: &Runtime, instance: usize) -> Result<Vector2> {
    GET_GLOBAL_POSITION.call_vector2(rt, instance as u64)
}

/// Set the position in the canvas.
pub fn set_global_position(rt: &Runtime, instance: usize, pos: Vector2) -> Result<()> {
    SET_GLOBAL_POSITION.call_with_vector2(rt, instance as u64, pos)
}
