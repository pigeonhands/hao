//! `Godot.Control` — UI position, size, visibility, focus.

use hao_runtime::{Result, Runtime};

use super::GodotType;

crate::binding::binding_class! {
    ControlMethod on GodotType::Control;
    instance get_position         = "get_Position"          () -> { GodotType::Vector2 };
    instance set_position         = "set_Position"          ({ GodotType::Vector2 }) -> void;
    instance get_size             = "get_Size"              () -> { GodotType::Vector2 };
    instance set_size             = "set_Size"              ({ GodotType::Vector2 }) -> void;
    instance get_visible          = "get_Visible"           () -> bool;
    instance set_visible          = "set_Visible"           (bool) -> void;
    instance get_custom_minimum_size = "get_CustomMinimumSize" () -> { GodotType::Vector2 };
    instance set_custom_minimum_size = "set_CustomMinimumSize" ({ GodotType::Vector2 }) -> void;
    instance get_tooltip_text     = "get_TooltipText"       () -> string;
    instance set_tooltip_text     = "set_TooltipText"       (string) -> void;
    instance is_visible_in_tree   = "IsVisibleInTree"       () -> bool;
    instance grab_focus           = "GrabFocus"             () -> void;
    instance has_focus            = "HasFocus"              () -> bool;
}

/// Whether the control is set visible (its own flag, ignoring parents).
pub fn get_visible(rt: &Runtime, instance: usize) -> Result<bool> {
    Ok(GET_VISIBLE.call1(rt, instance as u64)? != 0)
}

/// Show or hide the control and its children.
pub fn set_visible(rt: &Runtime, instance: usize, visible: bool) -> Result<()> {
    SET_VISIBLE.call2(rt, instance as u64, visible as u64)?;
    Ok(())
}

/// Whether the control is actually drawn: visible itself, with every parent
/// visible, and in the tree.
pub fn is_visible_in_tree(rt: &Runtime, instance: usize) -> Result<bool> {
    Ok(IS_VISIBLE_IN_TREE.call1(rt, instance as u64)? != 0)
}

/// Give the control keyboard focus.
pub fn grab_focus(rt: &Runtime, instance: usize) -> Result<()> {
    GRAB_FOCUS.call1(rt, instance as u64)?;
    Ok(())
}

/// Whether the control has keyboard focus.
pub fn has_focus(rt: &Runtime, instance: usize) -> Result<bool> {
    Ok(HAS_FOCUS.call1(rt, instance as u64)? != 0)
}
