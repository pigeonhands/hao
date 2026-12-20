//! `UnityEngine` method bindings, resolved at runtime by type, name and
//! parameter count.
//!
//! The binding machinery — [`Binding`], its typed call surface, and
//! [`FromReturnRegister`] — lives in [`hao_runtime::binding`], shared with
//! `hao-godot`. On Mono, [`Binding::resolve`](hao_runtime::binding::Binding::resolve)
//! goes through `Runtime::find_method_from_loaded`, which resolves the overload
//! by name and parameter count and JIT-compiles it. (First-parameter
//! disambiguation is CoreCLR-only, so the Unity bindings pick overloads by
//! arity alone.)
//!
//! Declare bindings with the [`bindings!`](crate::bindings) macro, naming each
//! declaring type by a [`UnityType`](crate::unity::UnityType) (or any
//! `hao::TypeRegistry`) variant:
//!
//! ```no_run
//! # mod demo {
//! use hao_mono_unity::unity::UnityType;
//! use hao_mono_unity::Vector3;
//! use hao_runtime::{Result, Runtime};
//!
//! hao_mono_unity::bindings! {
//!     TRANSFORM_GET_POSITION: UnityType::Transform, "get_position" 0;
//!     TRANSFORM_SET_POSITION: UnityType::Transform, "set_position" 1;
//! }
//!
//! pub fn get_position(rt: &Runtime, transform: usize) -> Result<Vector3> {
//!     TRANSFORM_GET_POSITION.call_vector3(rt, transform as u64)
//! }
//! # }
//! ```

pub use hao_runtime::binding::{Binding, FromReturnRegister};

/// Declares `UnityEngine` method bindings with lazy runtime resolution, naming
/// each declaring type by a [`UnityType`](crate::unity::UnityType) (or any
/// [`hao::TypeRegistry`]) variant checked at compile time, rather than a raw
/// string.
///
/// Three forms; the first and last match `hao-godot`'s:
///
/// - `NAME: UnityType::Transform, "get_position" 0;` — type, method name and the
///   full parameter count (optional parameters included).
/// - `NAME: UnityType::Graphics, "Blit" ("UnityEngine.Texture", "UnityEngine.RenderTexture");`
///   — the overload picked by its parameter types (full names), for overloads
///   that share a parameter count.
/// - `NAME: TransformMethod::GetPosition;` — assembly, type, name and arity all
///   from a [`hao::MethodRegistry`] variant.
///
/// Each entry becomes a `pub static Binding` resolved on first use via
/// `find_method_from_loaded` (name + arity on Mono).
#[macro_export]
macro_rules! bindings {
    ($($name:ident: $ty:path, $method:literal $param_count:literal;)*) => {
        $(#[doc = concat!(
            "`", stringify!($ty), "::", $method, "`, taking ", stringify!($param_count),
            " parameter(s)."
        )]
        pub static $name: $crate::binding::Binding = {
            const ASSEMBLY: &str = $ty.module();
            const TYPE_NAME: &str = $ty.full_name();
            const METHOD: &str = $method;
            const PARAM_COUNT: i32 = $param_count;
            // SAFETY: the binding names its method by declaring type, name
            // and arity (and parameter types where given); the code calling
            // it picks the `call*` that matches that signature.
            unsafe { $crate::binding::Binding::new(ASSEMBLY, TYPE_NAME, METHOD, PARAM_COUNT) }
        };)*
    };
    // Signature form: the overload is picked by its parameter types (full
    // names), for overloads with the same count.
    ($($name:ident: $ty:path, $method:literal ($($param:literal),* $(,)?);)*) => {
        $(#[doc = concat!(
            "`", stringify!($ty), "::", $method, "(", $($param, ",",)* ")`."
        )]
        pub static $name: $crate::binding::Binding = {
            const ASSEMBLY: &str = $ty.module();
            const TYPE_NAME: &str = $ty.full_name();
            const METHOD: &str = $method;
            const PARAMS: &[&str] = &[$($param),*];
            // SAFETY: the binding names its method by declaring type, name
            // and arity (and parameter types where given); the code calling
            // it picks the `call*` that matches that signature.
            unsafe {
                $crate::binding::Binding::new(ASSEMBLY, TYPE_NAME, METHOD, PARAMS.len() as i32)
                    .with_params(PARAMS)
            }
        };)*
    };
    // Method-registry form: assembly, type full name, method name and arity all
    // come from a `MethodRegistry` variant.
    ($($name:ident: $m:path;)*) => {
        $(#[doc = concat!(
            "`", stringify!($m), "` (declaring type, name and arity from its registry)."
        )]
        pub static $name: $crate::binding::Binding = {
            const ASSEMBLY: &str = $m.declaring().module();
            const TYPE_NAME: &str = $m.declaring().full_name();
            const METHOD: &str = $m.method_name();
            const PARAM_COUNT: i32 = $m.param_count();
            // SAFETY: the binding names its method by declaring type, name
            // and arity (and parameter types where given); the code calling
            // it picks the `call*` that matches that signature.
            unsafe { $crate::binding::Binding::new(ASSEMBLY, TYPE_NAME, METHOD, PARAM_COUNT) }
        };)*
    };
}
