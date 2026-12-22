//! Immediate-mode drawing with `UnityEngine.GL`, for use inside an
//! [`on_render`](crate::on_render) callback (it's only valid during rendering).
//!
//! ```no_run
//! use hao_il2cpp_unity::{gl, on_render, Color, Vector3};
//!
//! fn main() -> Result<(), hao_il2cpp_unity::runtime::Error> {
//!     on_render(|_camera| {
//!         gl::load_pixel_matrix(0.0, 1920.0, 0.0, 1080.0);
//!         gl::draw(gl::Mode::Triangles, || {
//!             gl::color(Color::rgb(1.0, 0.0, 0.0));
//!             gl::vertex(16.0, 16.0);
//!             gl::vertex(216.0, 16.0);
//!             gl::vertex(16.0, 116.0);
//!         });
//!     })?;
//!     Ok(())
//! }
//! ```
//!
//! An egui (or other GPU UI) backend would translate its tessellated output into
//! these calls, or hook the native graphics present for a full GPU surface — that
//! part is renderer-specific and up to the mod.

use hao_il2cpp_runtime::Result;

use crate::{binding::unity_class, Color};

/// The primitive topology passed to [`draw`]/[`begin`], matching Unity's `GL` modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
#[cfg_attr(feature = "reflect", repr(C))]
pub enum Mode {
    /// Each pair of vertices is a separate line (`GL.LINES`).
    Lines = 1,
    /// A connected line through every vertex (`GL.LINE_STRIP`).
    LineStrip = 2,
    /// Each three vertices are a separate triangle (`GL.TRIANGLES`).
    Triangles = 4,
    /// Each vertex after the first two adds a triangle with the previous two
    /// (`GL.TRIANGLE_STRIP`).
    TriangleStrip = 5,
    /// Each four vertices are a separate quad (`GL.QUADS`).
    Quads = 7,
}

unity_class! {
    fns "UnityEngine.CoreModule" "UnityEngine" "GL"; check gl_bindings_check;
    pub(crate) fn gl_begin(mode: i32) -> () = "Begin";
    /// Ends the primitive started by [`begin`].
    pub fn end() -> () = "End";
    /// Sets the current vertex colour.
    pub fn color(color: Color) -> () = "Color";
    /// Emits a 3D vertex.
    pub fn vertex3(x: f32, y: f32, z: f32) -> () = "Vertex3";
    /// Sets the texture coordinate for the next vertex.
    pub fn tex_coord(u: f32, v: f32) -> () = "TexCoord2";
    // The 3-arg Clear overload is a managed wrapper IL2CPP strips; this is the native one.
    pub(crate) fn gl_clear(clear_depth: bool, clear_color: bool, color: Color, depth: f32) -> () = "Clear";
    /// Sets up a pixel-space projection: `(left, bottom)` to `(right, top)` in pixels.
    pub fn load_pixel_matrix(left: f32, right: f32, bottom: f32, top: f32) -> () = "LoadPixelMatrix";
    /// Sets up an orthographic projection with coordinates from (0, 0) to (1, 1).
    pub fn load_ortho() -> () = "LoadOrtho";
    /// Saves the projection/model-view matrix; restore with [`pop_matrix`].
    pub fn push_matrix() -> () = "PushMatrix";
    /// Restores the matrices saved by [`push_matrix`].
    pub fn pop_matrix() -> () = "PopMatrix";
}

/// Begins a primitive of `mode`. Pair with [`end`]; prefer [`draw`].
pub fn begin(mode: Mode) -> Result<()> {
    gl_begin(mode as i32)
}

/// Draws a primitive: calls [`begin`], runs `body` (which emits [`color`] and
/// [`vertex`]/[`vertex3`]), then [`end`], even if `body` returns an error.
pub fn draw(mode: Mode, body: impl FnOnce()) -> Result<()> {
    begin(mode)?;
    body();
    end()
}

/// Emits a 2D vertex at z = 0.
pub fn vertex(x: f32, y: f32) -> Result<()> {
    vertex3(x, y, 0.0)
}

/// Clears the active render target to `color` (and optionally the depth buffer).
pub fn clear(clear_depth: bool, color: Color) -> Result<()> {
    gl_clear(clear_depth, true, color, 1.0)
}

/// Resolves every GL binding, for [`check_bindings`](crate::check_bindings).
pub(crate) fn check(out: &mut Vec<(String, hao_il2cpp_runtime::Error)>) {
    gl_bindings_check(out);
}
