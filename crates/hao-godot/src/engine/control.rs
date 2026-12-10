//! `Godot.Control` — UI position, size, visibility, focus.

use hao_runtime::{Result, Runtime};

use super::GodotType;

/// `Godot.Control`'s bound methods, with signatures from GodotSharp's
/// metadata (see [`GodotType`](super::GodotType)).
#[allow(clippy::enum_variant_names)]
#[derive(hao::MethodRegistry)]
#[registry(on = GodotType::Control)]
enum ControlMethod {
    #[sig(instance "get_Position" () -> { GodotType::Vector2 })]
    GetPosition,
    #[sig(instance "set_Position" ({ GodotType::Vector2 }) -> void)]
    SetPosition,
    #[sig(instance "get_Size" () -> { GodotType::Vector2 })]
    GetSize,
    #[sig(instance "set_Size" ({ GodotType::Vector2 }) -> void)]
    SetSize,
    #[sig(instance "get_Visible" () -> bool)]
    GetVisible,
    #[sig(instance "set_Visible" (bool) -> void)]
    SetVisible,
    #[sig(instance "get_CustomMinimumSize" () -> { GodotType::Vector2 })]
    GetCustomMinimumSize,
    #[sig(instance "set_CustomMinimumSize" ({ GodotType::Vector2 }) -> void)]
    SetCustomMinimumSize,
    #[sig(instance "get_TooltipText" () -> string)]
    GetTooltipText,
    #[sig(instance "set_TooltipText" (string) -> void)]
    SetTooltipText,
    #[sig(instance "IsVisibleInTree" () -> bool)]
    IsVisibleInTree,
    #[sig(instance "GrabFocus" () -> void)]
    GrabFocus,
    #[sig(instance "HasFocus" () -> bool)]
    HasFocus,
}

crate::bindings! {
    GET_POSITION: ControlMethod::GetPosition;
    SET_POSITION: ControlMethod::SetPosition;
    GET_SIZE: ControlMethod::GetSize;
    SET_SIZE: ControlMethod::SetSize;
    GET_VISIBLE: ControlMethod::GetVisible;
    SET_VISIBLE: ControlMethod::SetVisible;
    GET_CUSTOM_MINIMUM_SIZE: ControlMethod::GetCustomMinimumSize;
    SET_CUSTOM_MINIMUM_SIZE: ControlMethod::SetCustomMinimumSize;
    GET_TOOLTIP_TEXT: ControlMethod::GetTooltipText;
    SET_TOOLTIP_TEXT: ControlMethod::SetTooltipText;
    IS_VISIBLE_IN_TREE: ControlMethod::IsVisibleInTree;
    GRAB_FOCUS: ControlMethod::GrabFocus;
    HAS_FOCUS: ControlMethod::HasFocus;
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
