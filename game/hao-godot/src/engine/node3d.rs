//! `Godot.Node3D` — position, rotation, scale, visibility.

use hao_runtime::{Result, Runtime};

use crate::math::Vector3;

use super::GodotType;

crate::binding::binding_class! {
    Node3DMethod on GodotType::Node3D;
    instance get_position        = "get_Position"       () -> { GodotType::Vector3 };
    instance set_position        = "set_Position"       ({ GodotType::Vector3 }) -> void;
    instance get_rotation        = "get_Rotation"       () -> { GodotType::Vector3 };
    instance set_rotation        = "set_Rotation"       ({ GodotType::Vector3 }) -> void;
    instance get_scale           = "get_Scale"          () -> { GodotType::Vector3 };
    instance set_scale           = "set_Scale"          ({ GodotType::Vector3 }) -> void;
    instance get_global_position = "get_GlobalPosition" () -> { GodotType::Vector3 };
    instance set_global_position = "set_GlobalPosition" ({ GodotType::Vector3 }) -> void;
    instance get_visible         = "get_Visible"        () -> bool;
    instance set_visible         = "set_Visible"        (bool) -> void;
}

/// Position relative to the parent.
pub fn get_position(rt: &Runtime, instance: usize) -> Result<Vector3> {
    GET_POSITION
        .call_f32x3(rt, instance as u64)
        .map(Vector3::from)
}

/// Set the position relative to the parent.
pub fn set_position(rt: &Runtime, instance: usize, pos: Vector3) -> Result<()> {
    SET_POSITION.call_with_f32x3(rt, instance as u64, pos.into())
}

/// Whether the node is set visible (its own flag, ignoring parents).
pub fn get_visible(rt: &Runtime, instance: usize) -> Result<bool> {
    Ok(GET_VISIBLE.call1(rt, instance as u64)? != 0)
}

/// Show or hide the node and its children.
pub fn set_visible(rt: &Runtime, instance: usize, visible: bool) -> Result<()> {
    SET_VISIBLE.call2(rt, instance as u64, visible as u64)?;
    Ok(())
}
