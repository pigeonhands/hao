//! `Godot.CanvasItem` — 2D visibility, show/hide, modulate.

use hao_runtime::{Result, Runtime};

use super::GodotType;
use crate::Vector2;

crate::binding::binding_class! {
    CanvasItemMethod on GodotType::CanvasItem;
    instance get_visible               = "get_Visible"            () -> bool;
    instance set_visible               = "set_Visible"            (bool) -> void;
    instance show                      = "Show"                   () -> void;
    instance hide                      = "Hide"                   () -> void;
    instance get_modulate              = "get_Modulate"           () -> { GodotType::Color };
    instance set_modulate              = "set_Modulate"           ({ GodotType::Color }) -> void;
    instance is_visible_in_tree        = "IsVisibleInTree"        () -> bool;
    instance get_global_mouse_position = "GetGlobalMousePosition" () -> { GodotType::Vector2 };
    instance get_local_mouse_position  = "GetLocalMousePosition"  () -> { GodotType::Vector2 };
}

/// Whether the item is set visible (its own flag, ignoring parents).
pub fn get_visible(rt: &Runtime, instance: usize) -> Result<bool> {
    Ok(GET_VISIBLE.call1(rt, instance as u64)? != 0)
}

/// Show or hide the item and its children.
pub fn set_visible(rt: &Runtime, instance: usize, visible: bool) -> Result<()> {
    SET_VISIBLE.call2(rt, instance as u64, visible as u64)?;
    Ok(())
}

/// Make the item visible.
pub fn show(rt: &Runtime, instance: usize) -> Result<()> {
    SHOW.call1(rt, instance as u64)?;
    Ok(())
}

/// Hide the item.
pub fn hide(rt: &Runtime, instance: usize) -> Result<()> {
    HIDE.call1(rt, instance as u64)?;
    Ok(())
}

/// Whether the item is actually drawn: visible itself, with every parent
/// visible, and in the tree.
pub fn is_visible_in_tree(rt: &Runtime, instance: usize) -> Result<bool> {
    Ok(IS_VISIBLE_IN_TREE.call1(rt, instance as u64)? != 0)
}

/// The mouse position in this item's **world** (global canvas) coordinates.
pub fn get_global_mouse_position(rt: &Runtime, instance: usize) -> Result<Vector2> {
    GET_GLOBAL_MOUSE_POSITION
        .call_f32x2(rt, instance as u64)
        .map(Vector2::from)
}

/// The mouse position in this item's **local** coordinates.
pub fn get_local_mouse_position(rt: &Runtime, instance: usize) -> Result<Vector2> {
    GET_LOCAL_MOUSE_POSITION
        .call_f32x2(rt, instance as u64)
        .map(Vector2::from)
}
