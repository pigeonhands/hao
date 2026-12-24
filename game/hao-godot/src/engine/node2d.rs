//! `Godot.Node2D` — position, rotation, scale (local + global).

use hao_runtime::{Result, Runtime};

use crate::math::Vector2;

use super::GodotType;

crate::binding::binding_class! {
    Node2DMethod on GodotType::Node2D;
    instance get_position        = "get_Position"       () -> { GodotType::Vector2 };
    instance set_position        = "set_Position"       ({ GodotType::Vector2 }) -> void;
    instance get_rotation        = "get_Rotation"       () -> f32;
    instance set_rotation        = "set_Rotation"       (f32) -> void;
    instance get_scale           = "get_Scale"          () -> { GodotType::Vector2 };
    instance set_scale           = "set_Scale"          ({ GodotType::Vector2 }) -> void;
    instance get_global_position = "get_GlobalPosition" () -> { GodotType::Vector2 };
    instance set_global_position = "set_GlobalPosition" ({ GodotType::Vector2 }) -> void;
    instance get_global_rotation = "get_GlobalRotation" () -> f32;
    instance set_global_rotation = "set_GlobalRotation" (f32) -> void;
}

/// Position relative to the parent.
pub fn get_position(rt: &Runtime, instance: usize) -> Result<Vector2> {
    GET_POSITION
        .call_f32x2(rt, instance as u64)
        .map(Vector2::from)
}

/// Set the position relative to the parent.
pub fn set_position(rt: &Runtime, instance: usize, pos: Vector2) -> Result<()> {
    SET_POSITION.call_with_f32x2(rt, instance as u64, pos.into())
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
    GET_GLOBAL_POSITION
        .call_f32x2(rt, instance as u64)
        .map(Vector2::from)
}

/// Set the position in the canvas.
pub fn set_global_position(rt: &Runtime, instance: usize, pos: Vector2) -> Result<()> {
    SET_GLOBAL_POSITION.call_with_f32x2(rt, instance as u64, pos.into())
}
