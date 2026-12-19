//! `Godot.Window` — title, size.

use std::ffi::c_void;

use hao_runtime::{Result, Runtime};

use super::GodotType;

crate::binding::binding_class! {
    WindowMethod on GodotType::Window;
    instance get_title = "get_Title" () -> string;
    instance set_title = "set_Title" (string) -> void;
    instance get_size  = "get_Size"  () -> { GodotType::Vector2I };
    instance set_size  = "set_Size"  ({ GodotType::Vector2I }) -> void;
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
