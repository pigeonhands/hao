//! `UnityEngine` method bindings, resolved at runtime by type, name and
//! parameters.
//!
//! The binding machinery — [`Binding`], its typed call surface, and
//! [`FromReturnRegister`] — lives in [`hao_runtime::binding`], shared with
//! `hao-godot`, and is re-exported here. On Mono,
//! [`Binding::resolve`](hao_runtime::binding::Binding::resolve) finds the
//! overload by name and parameter count, by its first parameter's type, or by
//! its full parameter list, whichever the binding gives, and JIT-compiles it.
//!
//! Declare bindings with [`hao_runtime::bindings!`], naming each declaring
//! type by a [`UnityType`](crate::unity::UnityType) (or any
//! `hao::TypeRegistry`) variant:
//!
//! ```no_run
//! mod demo {
//!     use hao_mono_unity::unity::UnityType;
//!     use hao_mono_unity::Vector3;
//!     use hao_runtime::{Result, Runtime};
//!
//!     hao_runtime::bindings! {
//!         TRANSFORM_GET_POSITION: UnityType::Transform, "get_position" 0;
//!         TRANSFORM_SET_POSITION: UnityType::Transform, "set_position" 1;
//!         // Blit(Texture, RenderTexture), not Blit(Texture, Material).
//!         BLIT: UnityType::Graphics, "Blit" ("UnityEngine.Texture", "UnityEngine.RenderTexture");
//!     }
//!
//!     /// # Safety
//!     /// `transform` is the address of a live `UnityEngine.Transform`.
//!     pub unsafe fn get_position(rt: &Runtime, transform: usize) -> Result<Vector3> {
//!         TRANSFORM_GET_POSITION.call_f32x3(rt, transform as u64).map(Vector3::from)
//!     }
//! }
//! ```

pub use hao_runtime::binding::{Binding, FromReturnRegister};
