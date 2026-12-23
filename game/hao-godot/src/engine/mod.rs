//! Lazy-resolved bindings to GodotSharp engine types.
//!
//! Each binding resolves `GodotSharp` managed methods at first call via
//! [`crate::binding::Binding`] and caches the native pointer in a
//! [`OnceLock`](std::sync::OnceLock). This means:
//!
//! - **No build-time dependency** on `GodotSharp.dll` — the crate builds
//!   anywhere, and resolution happens at runtime when the game is running.
//! - **Thread-safe one-shot init** — the pointer is resolved once and
//!   reused for the lifetime of the process.
//! - **Overloads by count** — bindings specify the full parameter count,
//!   optional parameters included (`Node.GetChild(int idx, bool
//!   includeInternal = false)` is 2), and the wrappers pass C#'s defaults.
//!
//! These are the low-level layer: they take and return object addresses. To
//! walk the scene tree or keep an object, start from [`objects`](crate::objects).
//!
//! # Usage
//!
//! ```no_run
//! use hao_godot::engine::{engine, node, scene_tree};
//! use hao_runtime::{Result, Runtime};
//!
//! fn walk_tree(rt: &Runtime) -> Result<()> {
//!     // The addresses below are only good while the collector doesn't run:
//!     // hold it off for the walk (see "Objects between calls").
//!     if !rt.suppress_gc(1 << 20)? {
//!         return Ok(());
//!     }
//!     let walked = (|| {
//!         // Get the scene tree (Engine.GetMainLoop returns the SceneTree).
//!         let tree = engine::get_main_loop(rt)?;
//!         let root = scene_tree::get_root(rt, tree as usize)?;
//!
//!         // Walk children of the root node.
//!         let count = node::get_child_count(rt, root as usize)?;
//!         for i in 0..count {
//!             // child is a *const c_void pointing to the managed Node.
//!             let child = node::get_child(rt, root as usize, i)?;
//!             let _ = child;
//!         }
//!         Ok(())
//!     })();
//!     rt.resume_gc()?;
//!     walked
//! }
//! ```
//!
//! # Conventions
//!
//! Functions on an instance take `instance`, the address of the managed
//! object, and return managed objects as `*const c_void` (null for C#
//! `null`). `float` and `double` map to `f32` and `f64`, and
//! `Vector2`/`Vector3` to [`Vector2`](crate::Vector2)/[`Vector3`](crate::Vector3).
//! A `string` result is copied out into a Rust `String`. Each module's
//! `static`s are the raw [`Binding`]s, including
//! some with no wrapper function, for calling directly; see
//! [`binding`](crate::binding#calling) for which call fits which signature.
//!
//! # Objects between calls
//!
//! A per-frame callback runs outside managed code (see
//! [`lifecycle`](crate::lifecycle#where-callbacks-run)), where the collector
//! doesn't track an object address a call returned: it stays good until the
//! collector next runs, which any later call can cause. Three ways to stay
//! clear of that:
//!
//! - hold the collector off for a run of calls with
//!   [`Runtime::suppress_gc`](hao_runtime::Runtime::suppress_gc) and
//!   [`resume_gc`](hao_runtime::Runtime::resume_gc), as the example above
//!   does, and keep no address past it;
//! - use the wrappers that hold no address between their steps:
//!   [`node::get_name_string`], [`image::extract_rgba`] and every wrapper
//!   returning a `String`;
//! - root the object in a GC handle, below.
//!
//! To keep an object, root it in an
//! [`ObjectHandle`] as it is returned, and call
//! methods on the handle. A method of the handle's object that returns
//! another object or a `string` hands that back rooted or copied too:
//!
//! ```no_run
//! use hao_godot::engine::{engine, node, scene_tree, string_name};
//! use hao_runtime::{ObjectHandle, Result, Runtime};
//!
//! fn node_count(rt: &Runtime) -> Result<i32> {
//!     let get_main_loop = engine::GET_MAIN_LOOP.resolve(rt)?;
//!     let get_node_count = scene_tree::GET_NODE_COUNT.resolve(rt)?;
//!     // SAFETY: `static MainLoop Engine.GetMainLoop()`.
//!     let tree: ObjectHandle = unsafe { rt.call_returning_handle(get_main_loop, &[]) }?;
//!     // SAFETY: `int SceneTree.GetNodeCount()`, on the tree.
//!     Ok(unsafe { rt.call_on_handle(get_node_count, &tree, &[]) }? as i32)
//! }
//!
//! fn root_name(rt: &Runtime, tree: &ObjectHandle) -> Result<Option<String>> {
//!     let get_root = scene_tree::GET_ROOT.resolve(rt)?;
//!     let get_name = node::GET_NAME.resolve(rt)?;
//!     let to_string = string_name::TO_STRING.resolve(rt)?;
//!     // SAFETY: `Window SceneTree.GetRoot()`, `StringName Node.GetName()` and
//!     // `string StringName.ToString()`, each on the object before it.
//!     unsafe {
//!         let root = rt.call_on_handle_returning_handle(get_root, tree, &[])?;
//!         let name = rt.call_on_handle_returning_handle(get_name, &root, &[])?;
//!         rt.call_on_handle_returning_string(to_string, &name, &[])
//!     }
//! }
//! ```
//!
//! # Modules
//!
//! | Module | GodotSharp type | Highlights |
//! |--------|----------------|------------|
//! | [`engine`] | `Godot.Engine` | Frame counts, main loop, editor hint |
//! | [`time`] | `Godot.Time` | Tick counters |
//! | [`os`] | `Godot.OS` | Platform name, process ID |
//! | [`gd`] | `Godot.GD` | Print, push error/warning |
//! | [`performance`] | `Godot.Performance` | Monitor values (FPS, memory, …) |
//! | [`display_server`] | `Godot.DisplayServer` | Screen/window size and position |
//! | [`scene_tree`] | `Godot.SceneTree` | Root, quit, current scene, pause |
//! | [`node`] | `Godot.Node` | Name, parent, children, path, find |
//! | [`godot_object`] | `Godot.GodotObject` | ToString, class, instance ID, meta |
//! | [`node2d`] | `Godot.Node2D` | Position, rotation, scale (local + global) |
//! | [`node3d`] | `Godot.Node3D` | Position, rotation, scale, visibility |
//! | [`canvas_item`] | `Godot.CanvasItem` | 2D visibility, show/hide, modulate |
//! | [`control`] | `Godot.Control` | UI position, size, visibility, focus |
//! | [`window`] | `Godot.Window` | Title, size |
//! | [`camera2d`] | `Godot.Camera2D` | Zoom, offset, make current |
//! | [`camera3d`] | `Godot.Camera3D` | FOV, near/far, make current |
//! | [`viewport`] | `Godot.Viewport` | Mouse position, cameras, worlds |
//! | [`input`] | `Godot.Input` | Actions, keys, mouse, mouse mode |
//! | [`resource_loader`] | `Godot.ResourceLoader` | Load/exists |
//! | [`texture2d`] | `Godot.Texture2D` | GetImage, dimensions |
//! | [`atlas_texture`] | `Godot.AtlasTexture` | Atlas and region |
//! | [`image`] | `Godot.Image` | Decompress, convert, get data, extract RGBA, prepare texture reads |
//! | [`rendering_server`] | `Godot.RenderingServer` | Read a texture back from the GPU |
//! | [`string_name`] | `Godot.StringName` | Its text |
//! | [`timer`] | `Godot.Timer` | Start/stop, wait time, one-shot |
//! | [`animation_player`] | `Godot.AnimationPlayer` | Play/stop, speed scale |

mod godot_type;
pub use godot_type::GodotType;

use hao_runtime::{Binding, ObjectHandle, Result, Runtime};

/// Calls `binding`, a method returning a `string`, and copies the text out
/// before the thread leaves managed code; `None` for `null`.
fn call_returning_string(
    rt: &Runtime,
    binding: &Binding,
    arguments: &[u64],
) -> Result<Option<String>> {
    let method = binding.resolve(rt)?;
    // SAFETY: the binding's declaration vouches for the method's signature,
    // and the wrapper calling this passes that method's arguments.
    unsafe { rt.call_returning_string(method, arguments) }
}

/// Calls `binding`, a method returning an object, and roots the result in a
/// GC handle before the thread leaves managed code.
fn call_returning_handle(
    rt: &Runtime,
    binding: &Binding,
    arguments: &[u64],
) -> Result<ObjectHandle> {
    let method = binding.resolve(rt)?;
    // SAFETY: as for `call_returning_string`.
    unsafe { rt.call_returning_handle(method, arguments) }
}

pub mod animation_player;
mod atlas_cache;
pub mod atlas_texture;
pub mod camera2d;

pub mod camera3d;
pub mod canvas_item;
pub mod control;
pub mod display_server;
#[allow(clippy::module_inception)]
pub mod engine;
pub mod gd;
pub mod godot_object;
pub mod image;
pub mod input;
pub mod node;
pub mod node2d;
pub mod node3d;
pub mod os;
pub mod performance;
mod rect_call;
pub mod rendering_server;
pub mod resource_loader;
pub mod scene_tree;
pub mod string_name;
pub mod texture2d;
pub(crate) mod texture_readback;
pub mod time;
pub mod timer;
pub mod viewport;
pub mod window;
