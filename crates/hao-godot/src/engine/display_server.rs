//! `Godot.DisplayServer` — screen/window size and position.

use hao_runtime::{Result, Runtime};

crate::bindings! {
    SCREEN_GET_SIZE:     "Godot.DisplayServer" "ScreenGetSize"     1;
    WINDOW_GET_SIZE:     "Godot.DisplayServer" "WindowGetSize"     1;
    WINDOW_SET_SIZE:     "Godot.DisplayServer" "WindowSetSize"     2;
    WINDOW_GET_POSITION: "Godot.DisplayServer" "WindowGetPosition" 1;
    WINDOW_SET_POSITION: "Godot.DisplayServer" "WindowSetPosition" 2;
    GET_SCREEN_COUNT:    "Godot.DisplayServer" "GetScreenCount"    0;
}

/// Number of connected screens.
pub fn get_screen_count(rt: &Runtime) -> Result<i32> {
    Ok(GET_SCREEN_COUNT.call0(rt)? as i32)
}
