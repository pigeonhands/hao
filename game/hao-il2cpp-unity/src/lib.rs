//! Typed Unity wrappers for mods of Unity Il2Cpp games, on top of
//! [`hao_il2cpp_runtime`].
//!
//! The runtime crate finds and hooks methods by name. This crate wraps common
//! Unity functionality the same way for any Unity game: game objects and
//! components, UI, scenes, logging and time. Each Unity method is looked up the
//! first time it's used and checked against the game's real signature, so a
//! game whose Unity version differs gives an error rather than a crash.
//!
//! ```no_run
//! use std::sync::OnceLock;
//!
//! use hao_il2cpp_unity::{on_scene_loaded, TextOverlay};
//!
//! static OVERLAY: OnceLock<TextOverlay> = OnceLock::new();
//!
//! hao_il2cpp_unity::on_init(|_| {
//!     on_scene_loaded(|scene, _| {
//!         let overlay = OVERLAY.get_or_init(|| TextOverlay::new("my mod").unwrap());
//!         overlay.set_text(&format!("scene: {}", scene.name().unwrap())).unwrap();
//!     })
//! });
//! ```
//!
//! Unity's API may only be used from its main thread: inside hooks of methods
//! the game calls on it, such as [`on_scene_loaded`]'s callbacks.

#![cfg_attr(docsrs, feature(doc_cfg))]
#![warn(missing_docs)]

mod binding;
pub mod dispatch;
#[cfg(feature = "egui")]
pub mod egui {
    //! egui integration (requires the `egui` feature). See [`on_egui`].
    //!
    //! ```no_run
    //! use hao_il2cpp_unity::egui;
    //!
    //! fn main() -> Result<(), hao_il2cpp_unity::runtime::Error> {
    //!     egui::on_egui(|ctx| {
    //!         egui::Window::new("my mod").show(ctx, |ui| {
    //!             ui.label("hello from Rust");
    //!         });
    //!     })?;
    //!     Ok(())
    //! }
    //! ```
    pub use crate::egui_backend::{
        on_egui, register_user_texture, set_ui_scale, ui_scale, unregister_user_texture,
    };
    pub use ::egui::*;
}
#[cfg(feature = "egui")]
mod egui_atlas;
#[cfg(feature = "egui")]
mod egui_backend;
pub mod gl;
mod key_names;
mod lifecycle;
mod lookup_cache;
pub mod mesh;
mod objects;
mod overlay;
mod overlay_point;
mod quit;
#[cfg(feature = "reflect")]
pub mod reflect;
mod scene;
mod values;

pub use hao_il2cpp_runtime as runtime;
use hao_il2cpp_runtime::{Error, Il2Cpp, Il2CppString, Object, Result};
pub use lifecycle::{is_shutting_down, on_render, on_update, shutdown};

/// Runs `callback` once the game's Il2Cpp runtime has started, or straight
/// away if it already has: [`hao_il2cpp_runtime::on_init`], which also tells
/// [`dispatch`] that the thread starting the runtime is Unity's main thread.
pub fn on_init(callback: impl FnOnce(&'static Il2Cpp) -> Result<()> + Send + 'static) {
    hao_il2cpp_runtime::on_init(|il2cpp| {
        dispatch::adopt_init_thread();
        callback(il2cpp)
    });
}
pub use objects::{
    find_object_of_type, find_objects_of_type, Camera, Canvas, Component, ComponentType,
    GameObject, Material, Mesh, RawImage, RectTransform, RenderTexture, Shader, TextMeshPro,
    Texture2D, Transform, UnityObject,
};
pub use overlay::{OverlayCanvas, OverlaySurface, TextOverlay};
pub use quit::on_quit;
pub use scene::{on_scene_loaded, Scene};
pub use values::{
    Color, FilterMode, HideFlags, KeyCode, LoadSceneMode, Matrix4x4, Quaternion, RenderMode,
    TextureFormat, Vector2, Vector3,
};

use binding::unity_class;

unity_class! {
    Quaternion => "UnityEngine.CoreModule" "UnityEngine" "Quaternion"; check quaternion_bindings_check;
    /// A rotation from Euler angles in degrees (`Quaternion.Euler`).
    pub static fn euler(x: f32, y: f32, z: f32) -> Quaternion = "Euler";
}

fn il2cpp() -> Result<&'static Il2Cpp> {
    Il2Cpp::get().ok_or_else(|| Error::NotFound("the Il2Cpp runtime".into()))
}

unity_class! {
    fns "UnityEngine.CoreModule" "UnityEngine" "Debug"; check debug_bindings_check;
    pub(crate) fn debug_log(message: Object) -> () = "Log";
    pub(crate) fn debug_log_warning(message: Object) -> () = "LogWarning";
    pub(crate) fn debug_log_error(message: Object) -> () = "LogError";
}

/// `Debug.Log`: writes to the game's log (`Player.log`).
pub fn log(message: &str) -> Result<()> {
    debug_log(il2cpp()?.string(message)?.as_object())
}

/// `Debug.LogWarning`.
pub fn log_warning(message: &str) -> Result<()> {
    debug_log_warning(il2cpp()?.string(message)?.as_object())
}

/// `Debug.LogError`.
pub fn log_error(message: &str) -> Result<()> {
    debug_log_error(il2cpp()?.string(message)?.as_object())
}

/// `Time`.
pub mod time {
    use super::*;

    unity_class! {
        fns "UnityEngine.CoreModule" "UnityEngine" "Time"; check time_bindings_check;
        /// Seconds since the last frame.
        pub fn delta() -> f32 = "get_deltaTime";
        /// The total number of frames rendered since startup.
        pub fn frame_count() -> i32 = "get_frameCount";
        /// How fast game time passes; 0 pauses most games.
        pub fn scale() -> f32 = "get_timeScale";
        /// Sets [`scale`]: 1 is normal speed, 0.5 half speed, 0 pauses.
        pub fn set_scale(scale: f32) -> () = "set_timeScale";
        /// Seconds since the game started (scaled by [`scale`]).
        pub fn time() -> f32 = "get_time";
        /// Real seconds since startup, unaffected by [`scale`].
        pub fn realtime_since_startup() -> f32 = "get_realtimeSinceStartup";
    }
}

/// `UnityEngine.Screen`.
pub mod screen {
    use super::*;

    unity_class! {
        fns "UnityEngine.CoreModule" "UnityEngine" "Screen"; check screen_bindings_check;
        /// The window's width in pixels.
        pub fn width() -> i32 = "get_width";
        /// The window's height in pixels.
        pub fn height() -> i32 = "get_height";
    }

    /// `(width, height)` in pixels.
    pub fn size() -> Result<(i32, i32)> {
        Ok((width()?, height()?))
    }
}

/// `UnityEngine.Input` (the legacy input manager).
///
/// Poll it from [`on_update`], once per frame:
///
/// ```no_run
/// use hao_il2cpp_unity::{input, on_update, time, KeyCode};
///
/// fn main() -> Result<(), hao_il2cpp_unity::runtime::Error> {
///     on_update(|| {
///         // F2 toggles slow motion.
///         if input::key_down(KeyCode::F2).unwrap_or(false) {
///             let scale = time::scale().unwrap_or(1.0);
///             let _ = time::set_scale(if scale < 1.0 { 1.0 } else { 0.25 });
///         }
///     })?;
///     Ok(())
/// }
/// ```
pub mod input {
    use super::*;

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
}

/// `UnityEngine.Application`.
pub mod application {
    use super::*;

    unity_class! {
        fns "UnityEngine.CoreModule" "UnityEngine" "Application"; check application_bindings_check;
        /// Whether the game is running (always true in a built game; false in
        /// the editor outside play mode).
        pub fn is_playing() -> bool = "get_isPlaying";
        /// Quits the game with an exit code, after the
        /// [`on_quit`] callbacks.
        pub fn quit(exit_code: i32) -> () = "Quit";
    }
}

/// Resolves every wrapped Unity method against the running game, returning
/// the ones that are missing or have a different signature.
pub fn check_bindings() -> Vec<(String, Error)> {
    let mut out = Vec::new();
    objects::check(&mut out);
    gl::check(&mut out);
    mesh::check(&mut out);
    scene::check(&mut out);
    quaternion_bindings_check(&mut out);
    debug_bindings_check(&mut out);
    time::time_bindings_check(&mut out);
    screen::screen_bindings_check(&mut out);
    input::input_bindings_check(&mut out);
    application::application_bindings_check(&mut out);
    out
}

/// The README, so its examples are compiled as doctests.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
