//! `Godot.Node2D` — position, rotation, scale (local + global).

use hao_runtime::{Result, Runtime};

use crate::math::Vector2;

use super::GodotType;

crate::bindings! {
    GET_POSITION:        GodotType::Node2D, "get_Position"       0;
    SET_POSITION:        GodotType::Node2D, "set_Position"       1;
    GET_ROTATION:        GodotType::Node2D, "get_Rotation"       0;
    SET_ROTATION:        GodotType::Node2D, "set_Rotation"       1;
    GET_SCALE:           GodotType::Node2D, "get_Scale"          0;
    SET_SCALE:           GodotType::Node2D, "set_Scale"          1;
    GET_GLOBAL_POSITION: GodotType::Node2D, "get_GlobalPosition" 0;
    SET_GLOBAL_POSITION: GodotType::Node2D, "set_GlobalPosition" 1;
    GET_GLOBAL_ROTATION: GodotType::Node2D, "get_GlobalRotation" 0;
    SET_GLOBAL_ROTATION: GodotType::Node2D, "set_GlobalRotation" 1;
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
