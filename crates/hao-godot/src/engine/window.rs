//! `Godot.Window` — title, size.

use std::ffi::c_void;

use hao_runtime::{Result, Runtime};

use super::GodotType;

crate::bindings! {
    GET_TITLE: GodotType::Window, "get_Title" 0;
    SET_TITLE: GodotType::Window, "set_Title" 1;
    GET_SIZE:  GodotType::Window, "get_Size"  0;
    SET_SIZE:  GodotType::Window, "set_Size"  1;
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
