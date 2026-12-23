//! Attach to a Godot (CoreCLR / .NET) game from a native mod loaded before the
//! runtime starts (`LD_PRELOAD` on Linux).
//!
//! The attach machinery — hooking the loader and `coreclr_initialize` to capture
//! the running host — lives in [`hao_runtime::attach`]; this crate re-exports it
//! and adds `init_logging`, a one-call `tracing` setup for an injected mod
//! (`logging` feature, on by default).
//!
//! # Architecture
//!
//! - **[`lifecycle`]** — per-frame callbacks on the game's main thread.
//!   [`hook_frame_callback`](lifecycle::hook_frame_callback) and
//!   [`ensure_frame_pump`](lifecycle::ensure_frame_pump) set them up in any
//!   game with C#, on the method Godot itself calls into C# every frame:
//!   rewritten as GodotSharp loads, or hooked where it was loaded before.
//! - **[`dispatch`]** — work handed to the main thread from other threads, run
//!   each frame by the lifecycle pump.
//! - **[`objects`]** — [`SceneTree`], [`Node`] and [`Texture2D`], Rust
//!   types with methods for the game's own objects, safe to keep between
//!   frames.
//! - **[`engine`]** — the low-level layer: lazy-resolved bindings to `GodotSharp` engine types
//!   (`Engine`, `Time`, `OS`, `SceneTree`, `Node`, `Node2D`, `Node3D`,
//!   `Control`, `CanvasItem`, `Camera2D`, `Camera3D`, `Viewport`, `Input`,
//!   `GD`, `DisplayServer`, `Performance`, `ResourceLoader`, `Window`,
//!   `Timer`, `AnimationPlayer`, `GodotObject`).
//!
//! # Quick start
//!
//! ```no_run
//! #[used]
//! #[link_section = ".init_array"]
//! static LOAD: extern "C" fn() = load;
//!
//! extern "C" fn load() {
//!     hao_godot::init_logging();
//!     // Before the CLR loads GodotSharp, which is rewritten as it loads.
//!     hao_godot::lifecycle::hook_frame_callback("libmymod.so");
//!     hao_godot::on_clr_init(|host| {
//!         let runtime = host.attach_detected().unwrap();
//!         // For `hao_godot::runtime()`, which `objects` uses.
//!         let _ = hao_godot::set_runtime(runtime.clone());
//!         // Hooks the compiled method if GodotSharp was already loaded.
//!         hao_godot::lifecycle::ensure_frame_pump(&runtime).unwrap();
//!         hao_godot::on_process(|| {
//!             // Every frame, on Godot's main thread.
//!             let scene = hao_godot::SceneTree::current().and_then(|tree| tree.current_scene());
//!             if let Ok(Some(scene)) = scene {
//!                 let _ = scene.name();
//!             }
//!         });
//!     });
//! }
//! ```
//!
//! See the crate's examples for capturing the host, calling managed code, the
//! CoreCLR profiler, and rewriting the game assembly's IL.

#![cfg_attr(docsrs, feature(doc_cfg))]
#![warn(missing_docs)]

pub mod binding;
pub mod dispatch;
pub mod engine;
pub mod lifecycle;
pub mod objects;

#[cfg(feature = "reflect")]
pub mod reflect;

pub use engine::image::TextureRgba;
pub use hao_runtime::attach::{on_clr_init, ClrHost};
pub use hao_runtime::math::{Vector2, Vector2I, Vector3};
pub use hao_runtime::{math, runtime, set_runtime, Runtime};
pub use lifecycle::{is_shutting_down, on_process, shutdown};
pub use objects::{Node, SceneTree, Texture2D};

/// Allocates a console (on platforms that need one) and installs a `tracing`
/// subscriber writing to stderr, so a mod's logs are visible. The level comes
/// from `RUST_LOG`, defaulting to `info`. Safe to call more than once.
///
/// Needs the `logging` feature, on by default.
#[cfg(feature = "logging")]
pub fn init_logging() {
    hao_runtime::console::alloc_console();
    let filter =
        tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into());
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .try_init();
}

/// The README, so its examples are compiled as doctests.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
