//! `Godot.DisplayServer` — screen/window size and position.

use hao_runtime::{Result, Runtime};

use super::GodotType;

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
}

crate::bindings! {
    SCREEN_GET_SIZE: DisplayServerMethod::ScreenGetSize;
    WINDOW_GET_SIZE: DisplayServerMethod::WindowGetSize;
    WINDOW_SET_SIZE: DisplayServerMethod::WindowSetSize;
    WINDOW_GET_POSITION: DisplayServerMethod::WindowGetPosition;
    WINDOW_SET_POSITION: DisplayServerMethod::WindowSetPosition;
    GET_SCREEN_COUNT: DisplayServerMethod::GetScreenCount;
}

/// Number of connected screens.
pub fn get_screen_count(rt: &Runtime) -> Result<i32> {
    Ok(GET_SCREEN_COUNT.call0(rt)? as i32)
}
