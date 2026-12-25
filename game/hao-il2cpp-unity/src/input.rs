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
//!
//! These functions read the real input, also while the `egui` overlay keeps
//! some of it from the game.

use std::cell::Cell;

use crate::{
    binding::unity_class, runtime::Il2CppString, runtime::Result, KeyCode, Vector2, Vector3,
};

unity_class! {
    fns "UnityEngine.InputLegacyModule" "UnityEngine" "Input"; check input_bindings_check;
    fn get_key(key: KeyCode) -> bool = "GetKey";
    fn get_key_down(key: KeyCode) -> bool = "GetKeyDown";
    fn get_key_up(key: KeyCode) -> bool = "GetKeyUp";
    fn get_mouse_button(button: i32) -> bool = "GetMouseButton";
    fn get_mouse_scroll_delta() -> Vector2 = "get_mouseScrollDelta";
    fn get_input_string() -> Il2CppString = "get_inputString";
    /// The cursor position in pixels, origin at the bottom left.
    pub fn mouse_position() -> Vector3 = "get_mousePosition";
}

/// Whether `key` is held this frame.
pub fn key(key: KeyCode) -> Result<bool> {
    with_real_input(|| get_key(key))
}

/// Whether `key` was pressed this frame.
pub fn key_down(key: KeyCode) -> Result<bool> {
    with_real_input(|| get_key_down(key))
}

/// Whether `key` was released this frame.
pub fn key_up(key: KeyCode) -> Result<bool> {
    with_real_input(|| get_key_up(key))
}

/// Whether mouse `button` (0 left, 1 right, 2 middle) is held.
pub fn mouse_button(button: i32) -> Result<bool> {
    with_real_input(|| get_mouse_button(button))
}

/// The scroll wheel movement this frame (`x` horizontal, `y` vertical).
pub fn scroll_delta() -> Result<Vector2> {
    with_real_input(get_mouse_scroll_delta)
}

/// The characters typed this frame (including `\b` for backspace and `\r`
/// for return), for driving a text field.
pub fn input_string() -> Result<String> {
    Ok(with_real_input(get_input_string)?
        .to_rust()
        .unwrap_or_default())
}

thread_local! {
    static READING_REAL_INPUT: Cell<bool> = const { Cell::new(false) };
}

/// Runs `read` with nothing kept from the reads of input it makes on this
/// thread.
pub(crate) fn with_real_input<R>(read: impl FnOnce() -> R) -> R {
    /// Puts the setting back, also when a managed exception unwinds.
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            READING_REAL_INPUT.set(self.0);
        }
    }
    let _restore = Restore(READING_REAL_INPUT.replace(true));
    read()
}

/// Whether this thread is inside [`with_real_input`].
#[cfg(feature = "egui")]
pub(crate) fn reading_real_input() -> bool {
    READING_REAL_INPUT.get()
}

#[cfg(all(test, feature = "egui"))]
mod tests {
    use super::*;

    #[test]
    fn real_input_is_read_until_the_outermost_read_ends() {
        assert!(!reading_real_input());
        with_real_input(|| {
            with_real_input(|| assert!(reading_real_input()));
            assert!(reading_real_input());
        });
        assert!(!reading_real_input());
    }
}
