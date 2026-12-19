//! `Godot.DisplayServer` — screen/window size and position.

use hao_runtime::{Result, Runtime};

use super::GodotType;
use crate::Vector2I;

crate::binding::binding_class! {
    DisplayServerMethod on GodotType::DisplayServer;
    static screen_get_size     = "ScreenGetSize"     (i32) -> { GodotType::Vector2I };
    static window_get_size     = "WindowGetSize"     (i32) -> { GodotType::Vector2I };
    static window_set_size     = "WindowSetSize"     ({ GodotType::Vector2I }, i32) -> void;
    static window_get_position = "WindowGetPosition" (i32) -> { GodotType::Vector2I };
    static window_set_position = "WindowSetPosition" ({ GodotType::Vector2I }, i32) -> void;
    static get_screen_count    = "GetScreenCount"    () -> i32;
    static mouse_get_position  = "MouseGetPosition"  () -> { GodotType::Vector2I };
}

/// Number of connected screens.
pub fn get_screen_count(rt: &Runtime) -> Result<i32> {
    Ok(GET_SCREEN_COUNT.call0(rt)? as i32)
}

/// The mouse position in **screen** (desktop pixel) coordinates. Global and
/// node-free, unlike the viewport/canvas-item variants.
pub fn mouse_get_position(rt: &Runtime) -> Result<Vector2I> {
    // A no-arg static returning a 2×i32 struct: it comes back packed in the
    // integer return register (x in the low 32 bits, y in the high 32).
    let packed = MOUSE_GET_POSITION.call0(rt)?;
    Ok(Vector2I::new(packed as i32, (packed >> 32) as i32))
}
