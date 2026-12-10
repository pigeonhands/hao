//! `Godot.CanvasItem` — 2D visibility, show/hide, modulate.

use hao_runtime::{Result, Runtime};

use super::GodotType;

/// `Godot.CanvasItem`'s bound methods, with signatures from GodotSharp's
/// metadata (see [`GodotType`](super::GodotType)).
#[allow(clippy::enum_variant_names)]
#[derive(hao::MethodRegistry)]
#[registry(on = GodotType::CanvasItem)]
enum CanvasItemMethod {
    #[sig(instance "get_Visible" () -> bool)]
    GetVisible,
    #[sig(instance "set_Visible" (bool) -> void)]
    SetVisible,
    #[sig(instance "Show" () -> void)]
    Show,
    #[sig(instance "Hide" () -> void)]
    Hide,
    #[sig(instance "get_Modulate" () -> { GodotType::Color })]
    GetModulate,
    #[sig(instance "set_Modulate" ({ GodotType::Color }) -> void)]
    SetModulate,
    #[sig(instance "IsVisibleInTree" () -> bool)]
    IsVisibleInTree,
}

crate::bindings! {
    GET_VISIBLE: CanvasItemMethod::GetVisible;
    SET_VISIBLE: CanvasItemMethod::SetVisible;
    SHOW: CanvasItemMethod::Show;
    HIDE: CanvasItemMethod::Hide;
    GET_MODULATE: CanvasItemMethod::GetModulate;
    SET_MODULATE: CanvasItemMethod::SetModulate;
    IS_VISIBLE_IN_TREE: CanvasItemMethod::IsVisibleInTree;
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
