//! `Godot.Input` — actions, keys, mouse buttons, mouse mode.

use hao_runtime::{Result, Runtime};

use super::GodotType;

/// `Godot.Input`'s bound methods, with signatures from GodotSharp's
/// metadata (see [`GodotType`](super::GodotType)).
#[allow(clippy::enum_variant_names)]
#[derive(hao::MethodRegistry)]
#[registry(on = GodotType::Input)]
enum InputMethod {
    #[sig(static "IsActionPressed" ({ GodotType::StringName }, bool) -> bool)]
    IsActionPressed,
    #[sig(static "IsActionJustPressed" ({ GodotType::StringName }, bool) -> bool)]
    IsActionJustPressed,
    #[sig(static "IsActionJustReleased" ({ GodotType::StringName }, bool) -> bool)]
    IsActionJustReleased,
    #[sig(static "IsKeyPressed" ({ GodotType::Key }) -> bool)]
    IsKeyPressed,
    #[sig(static "IsMouseButtonPressed" ({ GodotType::MouseButton }) -> bool)]
    IsMouseButtonPressed,
    #[sig(static "set_MouseMode" ({ GodotType::InputMouseModeEnum }) -> void)]
    SetMouseMode,
    #[sig(static "get_MouseMode" () -> { GodotType::InputMouseModeEnum })]
    GetMouseMode,
}

crate::bindings! {
    IS_ACTION_PRESSED: InputMethod::IsActionPressed;
    IS_ACTION_JUST_PRESSED: InputMethod::IsActionJustPressed;
    IS_ACTION_JUST_RELEASED: InputMethod::IsActionJustReleased;
    IS_KEY_PRESSED: InputMethod::IsKeyPressed;
    IS_MOUSE_BUTTON_PRESSED: InputMethod::IsMouseButtonPressed;
    SET_MOUSE_MODE: InputMethod::SetMouseMode;
    GET_MOUSE_MODE: InputMethod::GetMouseMode;
}

// Note: there is no mouse-position method on `Godot.Input`. Use the real ones:
// `display_server::mouse_get_position` (screen), `viewport::get_mouse_position`
// (window), or `canvas_item::get_global_mouse_position` (world).

/// Whether the input action named by `action` (a managed `StringName`) is
/// held.
pub fn is_action_pressed(rt: &Runtime, action: usize) -> Result<bool> {
    // IsActionPressed(StringName action, bool exactMatch = false)
    Ok(IS_ACTION_PRESSED.call2(rt, action as u64, 0)? != 0)
}

/// Whether the action named by `action` (a managed `StringName`) was
/// pressed this frame.
pub fn is_action_just_pressed(rt: &Runtime, action: usize) -> Result<bool> {
    // IsActionJustPressed(StringName action, bool exactMatch = false)
    Ok(IS_ACTION_JUST_PRESSED.call2(rt, action as u64, 0)? != 0)
}

/// Whether a key is held; `keycode` is a Godot `Key` value.
pub fn is_key_pressed(rt: &Runtime, keycode: u64) -> Result<bool> {
    Ok(IS_KEY_PRESSED.call1(rt, keycode)? != 0)
}

/// Whether a mouse button is held; `button` is a Godot `MouseButton` value
/// (1 left, 2 right, 3 middle).
pub fn is_mouse_button_pressed(rt: &Runtime, button: u64) -> Result<bool> {
    Ok(IS_MOUSE_BUTTON_PRESSED.call1(rt, button)? != 0)
}
