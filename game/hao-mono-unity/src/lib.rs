//! Typed bindings to a Mono (Unity) game's runtime, for native mods built on
//! [`hao_runtime`].
//!
//! This is the Mono counterpart to `hao-godot`: the method-binding machinery
//! ([`Binding`](hao_runtime::binding::Binding) and its typed call surface)
//! lives in [`hao_runtime::binding`] and works for both CoreCLR and Mono, so
//! this crate adds only the Unity-specific parts — a [`UnityType`]
//! registry, typed wrappers for common `UnityEngine` types, and field
//! convenience ([`FieldOf`]) over [`hao_runtime::memory::Field`],
//! and texture readback ([`Sprite::read_rgba`](unity::Sprite::read_rgba)) for
//! pulling a game's (usually GPU-only) images back to the CPU.
//!
//! The runtime itself is attached to by whatever loads the mod
//! ([`Runtime::mono_attach`]); store it once with [`set_runtime`], then get it with [`runtime`] wherever a
//! wrapper needs it.
//!
//! ```no_run
//! use hao_mono_unity::unity::Transform;
//! use hao_mono_unity::{runtime, set_runtime, Runtime, Vector3};
//!
//! /// Called once by the injector, after it has attached to the game's Mono
//! /// domain.
//! pub fn init(attached: Runtime) {
//!     // The first runtime stored stays.
//!     let _ = set_runtime(attached);
//! }
//!
//! /// Moves a `Transform` to a world-space point.
//! ///
//! /// # Safety
//! /// `transform` is the address of a live `UnityEngine.Transform`.
//! pub unsafe fn teleport(transform: usize, x: f32, y: f32, z: f32) -> hao_runtime::Result<()> {
//!     // SAFETY: the caller's promise.
//!     let transform = unsafe { Transform::from_addr(transform) };
//!     transform.set_position(runtime()?, Vector3::new(x, y, z))
//! }
//! ```

#![cfg_attr(docsrs, feature(doc_cfg))]
#![warn(missing_docs)]

pub mod binding;
pub mod field;
pub mod unity;

pub use field::FieldOf;
pub use hao_runtime::math::{Vector2, Vector2I, Vector3};
pub use hao_runtime::{runtime, set_runtime, Runtime};
pub use unity::UnityType;

/// The README, so its examples are compiled as doctests.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
