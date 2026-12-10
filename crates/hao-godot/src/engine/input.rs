//! `Godot.Input` — actions, keys, mouse buttons, mouse mode.

use hao_runtime::{Result, Runtime};

use super::GodotType;

crate::bindings! {
    IS_ACTION_PRESSED:       GodotType::Input, "IsActionPressed"       2;
    IS_ACTION_JUST_PRESSED:  GodotType::Input, "IsActionJustPressed"   2;
    IS_ACTION_JUST_RELEASED: GodotType::Input, "IsActionJustReleased"  2;
    IS_KEY_PRESSED:          GodotType::Input, "IsKeyPressed"          1;
    IS_MOUSE_BUTTON_PRESSED: GodotType::Input, "IsMouseButtonPressed"  1;
    GET_MOUSE_POSITION:      GodotType::Input, "GetGlobalMousePosition" 0;
    SET_MOUSE_MODE:          GodotType::Input, "set_MouseMode"         1;
    GET_MOUSE_MODE:          GodotType::Input, "get_MouseMode"         0;
}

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
