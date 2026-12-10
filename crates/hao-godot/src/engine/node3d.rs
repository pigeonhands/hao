//! `Godot.Node3D` — position, rotation, scale, visibility.

use hao_runtime::{Result, Runtime};

use crate::math::Vector3;

use super::GodotType;

/// `Godot.Node3D`'s bound methods, with signatures from GodotSharp's
/// metadata (see [`GodotType`](super::GodotType)).
#[allow(clippy::enum_variant_names)]
#[derive(hao::MethodRegistry)]
#[registry(on = GodotType::Node3D)]
enum Node3DMethod {
    #[sig(instance "get_Position" () -> { GodotType::Vector3 })]
    GetPosition,
    #[sig(instance "set_Position" ({ GodotType::Vector3 }) -> void)]
    SetPosition,
    #[sig(instance "get_Rotation" () -> { GodotType::Vector3 })]
    GetRotation,
    #[sig(instance "set_Rotation" ({ GodotType::Vector3 }) -> void)]
    SetRotation,
    #[sig(instance "get_Scale" () -> { GodotType::Vector3 })]
    GetScale,
    #[sig(instance "set_Scale" ({ GodotType::Vector3 }) -> void)]
    SetScale,
    #[sig(instance "get_GlobalPosition" () -> { GodotType::Vector3 })]
    GetGlobalPosition,
    #[sig(instance "set_GlobalPosition" ({ GodotType::Vector3 }) -> void)]
    SetGlobalPosition,
    #[sig(instance "get_Visible" () -> bool)]
    GetVisible,
    #[sig(instance "set_Visible" (bool) -> void)]
    SetVisible,
}

crate::bindings! {
    GET_POSITION: Node3DMethod::GetPosition;
    SET_POSITION: Node3DMethod::SetPosition;
    GET_ROTATION: Node3DMethod::GetRotation;
    SET_ROTATION: Node3DMethod::SetRotation;
    GET_SCALE: Node3DMethod::GetScale;
    SET_SCALE: Node3DMethod::SetScale;
    GET_GLOBAL_POSITION: Node3DMethod::GetGlobalPosition;
    SET_GLOBAL_POSITION: Node3DMethod::SetGlobalPosition;
    GET_VISIBLE: Node3DMethod::GetVisible;
    SET_VISIBLE: Node3DMethod::SetVisible;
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
