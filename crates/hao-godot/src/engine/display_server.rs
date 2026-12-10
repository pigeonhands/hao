//! `Godot.DisplayServer` — screen/window size and position.

use hao_runtime::{Result, Runtime};

use super::GodotType;

crate::bindings! {
    SCREEN_GET_SIZE:     GodotType::DisplayServer, "ScreenGetSize"     1;
    WINDOW_GET_SIZE:     GodotType::DisplayServer, "WindowGetSize"     1;
    WINDOW_SET_SIZE:     GodotType::DisplayServer, "WindowSetSize"     2;
    WINDOW_GET_POSITION: GodotType::DisplayServer, "WindowGetPosition" 1;
    WINDOW_SET_POSITION: GodotType::DisplayServer, "WindowSetPosition" 2;
    GET_SCREEN_COUNT:    GodotType::DisplayServer, "GetScreenCount"    0;
}

/// Number of connected screens.
pub fn get_screen_count(rt: &Runtime) -> Result<i32> {
    Ok(GET_SCREEN_COUNT.call0(rt)? as i32)
}
