//! `Godot.Window` — title, size.

use std::ffi::c_void;

use hao_runtime::{Result, Runtime};

use super::GodotType;

/// `Godot.Window`'s bound methods, with signatures from GodotSharp's
/// metadata (see [`GodotType`](super::GodotType)).
#[allow(clippy::enum_variant_names)]
#[derive(hao::MethodRegistry)]
#[registry(on = GodotType::Window)]
enum WindowMethod {
    #[sig(instance "get_Title" () -> string)]
    GetTitle,
    #[sig(instance "set_Title" (string) -> void)]
    SetTitle,
    #[sig(instance "get_Size" () -> { GodotType::Vector2I })]
    GetSize,
    #[sig(instance "set_Size" ({ GodotType::Vector2I }) -> void)]
    SetSize,
}

crate::bindings! {
    GET_TITLE: WindowMethod::GetTitle;
    SET_TITLE: WindowMethod::SetTitle;
    GET_SIZE: WindowMethod::GetSize;
    SET_SIZE: WindowMethod::SetSize;
}

/// The window title, as a managed `string`.
pub fn get_title(rt: &Runtime, instance: usize) -> Result<*const c_void> {
    GET_TITLE.call_ptr(rt, &[instance as u64])
}

/// Set the window title; `title` is a managed `string`.
pub fn set_title(rt: &Runtime, instance: usize, title: usize) -> Result<()> {
    SET_TITLE.call2(rt, instance as u64, title as u64)?;
    Ok(())
}
