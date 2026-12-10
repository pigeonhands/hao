//! `Godot.Node3D` — position, rotation, scale, visibility.

use hao_runtime::{Result, Runtime};

use crate::math::Vector3;

use super::GodotType;

crate::bindings! {
    GET_POSITION:        GodotType::Node3D, "get_Position"       0;
    SET_POSITION:        GodotType::Node3D, "set_Position"       1;
    GET_ROTATION:        GodotType::Node3D, "get_Rotation"       0;
    SET_ROTATION:        GodotType::Node3D, "set_Rotation"       1;
    GET_SCALE:           GodotType::Node3D, "get_Scale"          0;
    SET_SCALE:           GodotType::Node3D, "set_Scale"          1;
    GET_GLOBAL_POSITION: GodotType::Node3D, "get_GlobalPosition" 0;
    SET_GLOBAL_POSITION: GodotType::Node3D, "set_GlobalPosition" 1;
    GET_VISIBLE:         GodotType::Node3D, "get_Visible"        0;
    SET_VISIBLE:         GodotType::Node3D, "set_Visible"        1;
}

/// Position relative to the parent.
pub fn get_position(rt: &Runtime, instance: usize) -> Result<Vector3> {
    GET_POSITION.call_vector3(rt, instance as u64)
}

/// Set the position relative to the parent.
pub fn set_position(rt: &Runtime, instance: usize, pos: Vector3) -> Result<()> {
    SET_POSITION.call_with_vector3(rt, instance as u64, pos)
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
