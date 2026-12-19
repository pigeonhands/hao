//! `Godot.Input` — actions, keys, mouse buttons, mouse mode.

use hao_runtime::{Result, Runtime};

use super::GodotType;

crate::binding::binding_class! {
    InputMethod on GodotType::Input;
    static is_action_pressed       = "IsActionPressed"      ({ GodotType::StringName }, bool) -> bool;
    static is_action_just_pressed  = "IsActionJustPressed"  ({ GodotType::StringName }, bool) -> bool;
    static is_action_just_released = "IsActionJustReleased" ({ GodotType::StringName }, bool) -> bool;
    static is_key_pressed          = "IsKeyPressed"         ({ GodotType::Key }) -> bool;
    static is_mouse_button_pressed = "IsMouseButtonPressed" ({ GodotType::MouseButton }) -> bool;
    static set_mouse_mode          = "set_MouseMode"        ({ GodotType::InputMouseModeEnum }) -> void;
    static get_mouse_mode          = "get_MouseMode"        () -> { GodotType::InputMouseModeEnum };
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
