//! Typed bindings to a Mono (Unity) game's runtime, for native mods built on
//! [`hao_runtime`].
//!
//! This is the Mono counterpart to `hao-godot`: the method-binding machinery
//! ([`Binding`](hao_runtime::binding::Binding) and its typed call surface)
//! lives in [`hao_runtime::binding`] and works for both CoreCLR and Mono, so
//! this crate adds only the Unity-specific parts — a [`UnityType`](unity::UnityType)
//! registry, typed wrappers for common `UnityEngine` types, and field
//! convenience ([`FieldOf`](field::FieldOf)) over [`hao_runtime::memory::Field`],
//! and texture readback ([`Sprite::read_rgba`](unity::Sprite::read_rgba)) for
//! pulling a game's (usually GPU-only) images back to the CPU.
//!
//! The runtime itself is captured by whoever injects the mod (e.g. `xur-stub`);
//! call [`set_runtime`] once it is attached, then use [`runtime`] from the
//! wrappers.

#![cfg_attr(docsrs, feature(doc_cfg))]
#![warn(missing_docs)]

pub mod binding;
pub mod field;
pub mod unity;

pub use field::FieldOf;
pub use hao_runtime::math::{Vector2, Vector2I, Vector3};
pub use hao_runtime::Runtime;
pub use unity::UnityType;

use std::sync::OnceLock;

static RUNTIME: OnceLock<Runtime> = OnceLock::new();

/// Stores the attached Mono runtime for use by the [`unity`] wrappers. Call
/// once after the host runtime has been captured.
pub fn set_runtime(rt: Runtime) {
    let _ = RUNTIME.set(rt);
}

/// Returns the stored runtime, or an error if [`set_runtime`] hasn't been
/// called yet.
pub fn runtime() -> hao_runtime::Result<&'static Runtime> {
    RUNTIME.get().ok_or_else(|| {
        hao_runtime::Error::NotFound("runtime not set — call set_runtime first".into())
    })
}
