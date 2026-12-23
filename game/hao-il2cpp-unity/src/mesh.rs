//! Meshes built from Rust slices and drawn straight away, for overlays that
//! have many triangles to draw each frame.
//!
//! [`gl`](crate::gl) makes a call into the game per vertex attribute. A
//! [`Mesh`] takes each attribute of every vertex in one call, and
//! [`Mesh::draw_now`] draws them all in another:
//!
//! ```no_run
//! use hao_il2cpp_unity::{gl, on_render, Color, Material, Matrix4x4, Mesh, Shader, Vector3};
//!
//! fn main() -> Result<(), hao_il2cpp_unity::runtime::Error> {
//!     let material = Material::new(Shader::find("Sprites/Default")?.unwrap())?;
//!     let triangle = Mesh::new()?;
//!     triangle.set_vertices(&[
//!         Vector3::new(16.0, 16.0, 0.0),
//!         Vector3::new(216.0, 16.0, 0.0),
//!         Vector3::new(16.0, 116.0, 0.0),
//!     ])?;
//!     triangle.set_colors(&[Color::RED; 3])?;
//!     triangle.set_triangles(&[0, 1, 2])?;
//!     on_render(move |_camera| {
//!         let _ = gl::load_pixel_matrix(0.0, 1920.0, 0.0, 1080.0);
//!         let _ = material.set_pass(0);
//!         let _ = triangle.draw_now(Matrix4x4::IDENTITY);
//!     })?;
//!     Ok(())
//! }
//! ```
//!
//! (Objects kept between frames, as the two above are, need a
//! [`GcHandle`](crate::runtime::GcHandle) to stay alive.)
//!
//! `Graphics.DrawMeshNow` doesn't work from every camera's callback: in a game
//! that renders a second camera before its main one, drawing from that camera
//! gave nothing, with no error, where [`gl`](crate::gl) drew. The egui overlay
//! uses `gl` for that reason. Check what you draw in the game you draw it in.

use std::sync::OnceLock;

use hao_il2cpp_runtime::{Array, Class, Object, Result};

use crate::{binding::unity_class, il2cpp, Color, Matrix4x4, Mesh, Vector2, Vector3};

/// A class that arrays are made of, found once.
struct ElementClass {
    assembly: &'static str,
    namespace: &'static str,
    name: &'static str,
    class: OnceLock<Class>,
}

impl ElementClass {
    const fn new(assembly: &'static str, namespace: &'static str, name: &'static str) -> Self {
        Self {
            assembly,
            namespace,
            name,
            class: OnceLock::new(),
        }
    }

    fn get(&self) -> Result<Class> {
        if let Some(class) = self.class.get() {
            return Ok(*class);
        }
        let class = il2cpp()?.class(self.assembly, self.namespace, self.name)?;
        Ok(*self.class.get_or_init(|| class))
    }
}

static VECTOR3: ElementClass =
    ElementClass::new("UnityEngine.CoreModule", "UnityEngine", "Vector3");
static VECTOR2: ElementClass =
    ElementClass::new("UnityEngine.CoreModule", "UnityEngine", "Vector2");
static COLOR: ElementClass = ElementClass::new("UnityEngine.CoreModule", "UnityEngine", "Color");
static INT32: ElementClass = ElementClass::new("mscorlib", "System", "Int32");

/// A managed `Color[]` holding a copy of `colors`.
pub(crate) fn color_array(colors: &[Color]) -> Result<Object> {
    // SAFETY: `Color` mirrors `UnityEngine.Color`.
    Ok(unsafe { Array::new(il2cpp()?, COLOR.get()?, colors) }?.object())
}

unity_class! {
    fns "UnityEngine.CoreModule" "UnityEngine" "Graphics"; check graphics_bindings_check;
    pub(crate) fn draw_mesh_now(mesh: Mesh, matrix: Matrix4x4, material_index: i32) -> () = "DrawMeshNow";
}

impl Mesh {
    /// `new Mesh()`: an empty mesh.
    pub fn new() -> Result<Mesh> {
        let mesh = Mesh(
            il2cpp()?
                .class(Self::ASSEMBLY, Self::NAMESPACE, Self::NAME)?
                .new_object(),
        );
        mesh.ctor()?;
        Ok(mesh)
    }

    /// `Mesh.vertices`: the position of every vertex. Set these first; the
    /// other attributes must have as many entries.
    pub fn set_vertices(&self, vertices: &[Vector3]) -> Result<()> {
        // SAFETY: `Vector3` mirrors `UnityEngine.Vector3`.
        let array = unsafe { Array::new(il2cpp()?, VECTOR3.get()?, vertices) }?;
        self.set_vertices_raw(array.object())
    }

    /// `Mesh.uv`: the texture coordinate of every vertex.
    pub fn set_uv(&self, uv: &[Vector2]) -> Result<()> {
        // SAFETY: `Vector2` mirrors `UnityEngine.Vector2`.
        let array = unsafe { Array::new(il2cpp()?, VECTOR2.get()?, uv) }?;
        self.set_uv_raw(array.object())
    }

    /// `Mesh.colors`: the colour of every vertex.
    pub fn set_colors(&self, colors: &[Color]) -> Result<()> {
        self.set_colors_raw(color_array(colors)?)
    }

    /// `Mesh.triangles`: three vertex indices per triangle. A mesh indexes
    /// its first 65535 vertices.
    pub fn set_triangles(&self, triangles: &[i32]) -> Result<()> {
        // SAFETY: an `int` is an `i32`.
        let array = unsafe { Array::new(il2cpp()?, INT32.get()?, triangles) }?;
        self.set_triangles_raw(array.object())
    }

    /// `Graphics.DrawMeshNow`: draws the mesh straight away, moved by
    /// `matrix`, with the material pass that was last set
    /// ([`Material::set_pass`](crate::Material::set_pass)) and the projection
    /// [`gl`](crate::gl) has loaded. Only valid while rendering, e.g. in an
    /// [`on_render`](crate::on_render) callback.
    pub fn draw_now(&self, matrix: Matrix4x4) -> Result<()> {
        draw_mesh_now(*self, matrix, 0)
    }
}

/// Resolves the bindings a mesh is drawn with, for
/// [`check_bindings`](crate::check_bindings).
pub(crate) fn check(out: &mut Vec<(String, hao_il2cpp_runtime::Error)>) {
    graphics_bindings_check(out);
}
