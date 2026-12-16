//! `Godot.DisplayServer` — screen/window size and position.

use hao_runtime::{Result, Runtime};

use super::GodotType;
use crate::Vector2I;

/// `Godot.DisplayServer`'s bound methods, with signatures from GodotSharp's
/// metadata (see [`GodotType`](super::GodotType)).
#[allow(clippy::enum_variant_names)]
#[derive(hao::MethodRegistry)]
#[registry(on = GodotType::DisplayServer)]
enum DisplayServerMethod {
    #[sig(static "ScreenGetSize" (i32) -> { GodotType::Vector2I })]
    ScreenGetSize,
    #[sig(static "WindowGetSize" (i32) -> { GodotType::Vector2I })]
    WindowGetSize,
    #[sig(static "WindowSetSize" ({ GodotType::Vector2I }, i32) -> void)]
    WindowSetSize,
    #[sig(static "WindowGetPosition" (i32) -> { GodotType::Vector2I })]
    WindowGetPosition,
    #[sig(static "WindowSetPosition" ({ GodotType::Vector2I }, i32) -> void)]
    WindowSetPosition,
    #[sig(static "GetScreenCount" () -> i32)]
    GetScreenCount,
    #[sig(static "MouseGetPosition" () -> { GodotType::Vector2I })]
    MouseGetPosition,
}

crate::bindings! {
    SCREEN_GET_SIZE: DisplayServerMethod::ScreenGetSize;
    WINDOW_GET_SIZE: DisplayServerMethod::WindowGetSize;
    WINDOW_SET_SIZE: DisplayServerMethod::WindowSetSize;
    WINDOW_GET_POSITION: DisplayServerMethod::WindowGetPosition;
    WINDOW_SET_POSITION: DisplayServerMethod::WindowSetPosition;
    GET_SCREEN_COUNT: DisplayServerMethod::GetScreenCount;
    MOUSE_GET_POSITION: DisplayServerMethod::MouseGetPosition;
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
