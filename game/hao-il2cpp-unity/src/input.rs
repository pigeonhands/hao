//! `UnityEngine.Input` (the legacy input manager).
//!
//! Poll it from [`on_update`](crate::on_update), once per frame:
//!
//! ```no_run
//! use hao_il2cpp_unity::{input, on_update, time, KeyCode};
//!
//! fn main() -> Result<(), hao_il2cpp_unity::runtime::Error> {
//!     on_update(|| {
//!         // F2 toggles slow motion.
//!         if input::key_down(KeyCode::F2).unwrap_or(false) {
//!             let scale = time::scale().unwrap_or(1.0);
//!             let _ = time::set_scale(if scale < 1.0 { 1.0 } else { 0.25 });
//!         }
//!     })?;
//!     Ok(())
//! }
//! ```

use crate::{
    binding::unity_class, runtime::Il2CppString, runtime::Result, KeyCode, Vector2, Vector3,
};

unity_class! {
    fns "UnityEngine.InputLegacyModule" "UnityEngine" "Input"; check input_bindings_check;
    /// Whether `key` is held this frame.
    pub fn key(key: KeyCode) -> bool = "GetKey";
    /// Whether `key` was pressed this frame.
    pub fn key_down(key: KeyCode) -> bool = "GetKeyDown";
    /// Whether `key` was released this frame.
    pub fn key_up(key: KeyCode) -> bool = "GetKeyUp";
    /// Whether mouse `button` (0 left, 1 right, 2 middle) is held.
    pub fn mouse_button(button: i32) -> bool = "GetMouseButton";
    /// The cursor position in pixels, origin at the bottom left.
    pub fn mouse_position() -> Vector3 = "get_mousePosition";
    /// The scroll wheel movement this frame (`x` horizontal, `y` vertical).
    pub fn scroll_delta() -> Vector2 = "get_mouseScrollDelta";
    pub(crate) fn get_input_string() -> Il2CppString = "get_inputString";
}

/// The characters typed this frame (including `\b` for backspace and `\r`
/// for return), for driving a text field.
pub fn input_string() -> Result<String> {
    Ok(get_input_string()?.to_rust().unwrap_or_default())
}
