//! `Godot.Control` — UI position, size, visibility, focus.

use hao_runtime::{Result, Runtime};

use super::GodotType;

crate::bindings! {
    GET_POSITION:           GodotType::Control, "get_Position"          0;
    SET_POSITION:           GodotType::Control, "set_Position"          1;
    GET_SIZE:               GodotType::Control, "get_Size"              0;
    SET_SIZE:               GodotType::Control, "set_Size"              1;
    GET_VISIBLE:            GodotType::Control, "get_Visible"           0;
    SET_VISIBLE:            GodotType::Control, "set_Visible"           1;
    GET_CUSTOM_MINIMUM_SIZE: GodotType::Control, "get_CustomMinimumSize" 0;
    SET_CUSTOM_MINIMUM_SIZE: GodotType::Control, "set_CustomMinimumSize" 1;
    GET_TOOLTIP_TEXT:       GodotType::Control, "get_TooltipText"       0;
    SET_TOOLTIP_TEXT:       GodotType::Control, "set_TooltipText"       1;
    IS_VISIBLE_IN_TREE:    GodotType::Control, "IsVisibleInTree"       0;
    GRAB_FOCUS:            GodotType::Control, "GrabFocus"             0;
    HAS_FOCUS:             GodotType::Control, "HasFocus"              0;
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
