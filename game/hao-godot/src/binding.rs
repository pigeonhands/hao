//! GodotSharp method bindings, resolved at runtime by name + param count.
//!
//! The binding machinery — [`Binding`], its typed call surface, and
//! [`FromReturnRegister`] — lives in [`hao_runtime::binding`] so the CoreCLR
//! (`hao-godot`) and Mono (`hao-mono-unity`) crates share one copy. This module
//! re-exports it. Two macros declare bindings, filling each one's declaring
//! type from a [`GodotType`](crate::engine::GodotType) (or any
//! [`TypeRegistry`](hao::TypeRegistry)) rather than a raw string:
//! [`binding_class!`](crate::binding::binding_class) for the common case — a
//! method whose full signature is known, generating a `MethodRegistry` enum so
//! the binding is validated against parsed metadata — and
//! [`hao_runtime::bindings!`] for a method bound by name and parameter count
//! (or parameter types) alone:
//!
//! ```no_run
//! use hao_godot::engine::GodotType;
//!
//! hao_runtime::bindings! {
//!     ENGINE_GET_MAIN_LOOP: GodotType::Engine, "GetMainLoop" 0;
//!     // Node.GetChild(int idx, bool includeInternal = false)
//!     NODE_GET_CHILD: GodotType::Node, "GetChild" 2;
//!     // GD.Print(string), not GD.Print(params object[])
//!     GD_PRINT: GodotType::GD, "Print" 1 ("System.String");
//! }
//! ```
//!
//! With `binding_class!`:
//!
//! ```no_run
//! mod player {
//!     use hao_godot::engine::GodotType;
//!     use hao_godot::Vector2;
//!     use hao_runtime::{Result, Runtime};
//!
//!     // A game binds its own assembly's types with its own `TypeRegistry`;
//!     // engine types come from the built-in `GodotType`.
//!     #[derive(hao::TypeRegistry, Clone, Copy)]
//!     #[registry(namespace = "Game", assembly = "MyGame")]
//!     enum GameType {
//!         Player,
//!     }
//!
//!     // One block per declaring type generates the registry enum + a `Binding`
//!     // static per method; the wrappers pick the `call_*` variant and add logic.
//!     hao_godot::binding::binding_class! {
//!         Node2DBinding on GodotType::Node2D;
//!         instance get_position = "get_Position" () -> { GodotType::Vector2 };
//!         instance set_position = "set_Position" ({ GodotType::Vector2 }) -> void;
//!     }
//!     hao_godot::binding::binding_class! {
//!         PlayerBinding on GameType::Player;
//!         instance get_health = "get_Health" () -> f32;
//!     }
//!
//!     pub fn get_position(rt: &Runtime, node: usize) -> Result<Vector2> {
//!         GET_POSITION.call_f32x2(rt, node as u64).map(Vector2::from)
//!     }
//!
//!     pub fn set_position(rt: &Runtime, node: usize, pos: Vector2) -> Result<()> {
//!         SET_POSITION.call_with_f32x2(rt, node as u64, pos.into())
//!     }
//!
//!     pub fn get_health(rt: &Runtime, instance: usize) -> Result<f32> {
//!         GET_HEALTH.call_f32(rt, instance as u64)
//!     }
//! }
//! ```
//!
//! See [`hao_runtime::binding`] for the full list of `call*` variants and which
//! managed signature each matches. Pre-built bindings for common Godot types
//! live in [`engine`](crate::engine).

pub use hao_runtime::binding::{Binding, FromReturnRegister};

/// Declare one managed class's bindings in a single block — a `MethodRegistry`
/// enum (static-analysis / import path) plus a [`Binding`] static per method.
/// The well-named wrapper functions stay hand-written and call the generated
/// statics. See the macro's own docs for the grammar.
pub use hao_macros::binding_class;
