//! GodotSharp method bindings, resolved at runtime by name + param count.
//!
//! The binding machinery — [`Binding`], its typed call surface, and
//! [`FromReturnRegister`] — lives in [`hao_runtime::binding`] so the CoreCLR
//! (`hao-godot`) and Mono (`hao-mono-unity`) crates share one copy. This module
//! re-exports it and provides two declaration macros that fill each binding's
//! declaring type from a [`GodotType`](crate::engine::GodotType) (or any
//! [`TypeRegistry`](hao::TypeRegistry)) rather than a raw string:
//! [`binding_class!`](crate::binding::binding_class) for the common case — a
//! method whose full signature is known, generating a `MethodRegistry` enum so
//! the binding is validated against parsed metadata — and [`bindings!`](crate::bindings)
//! for the sig-free escape hatch (name + arity only).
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
//!         GET_POSITION.call_vector2(rt, node as u64)
//!     }
//!
//!     pub fn set_position(rt: &Runtime, node: usize, pos: Vector2) -> Result<()> {
//!         SET_POSITION.call_with_vector2(rt, node as u64, pos)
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
/// It supersedes the paired [`bindings!`](crate::bindings) registry form and a
/// hand-written `#[derive(hao::MethodRegistry)]` enum; the well-named wrapper
/// functions stay hand-written and call the generated statics. See the macro's
/// own docs for the grammar.
pub use hao_macros::binding_class;

/// Declares sig-free bindings with lazy runtime resolution, naming each declaring
/// type by a [`TypeRegistry`](hao::TypeRegistry) variant (checked at compile time)
/// rather than a raw string, and the method by name + arity. Engine types come from
/// [`GodotType`](crate::engine::GodotType); a game's own types come from a registry it
/// declares for its assembly.
///
/// For the common case — a method whose full signature is known — prefer
/// [`binding_class!`](crate::binding::binding_class), which also generates the
/// `MethodRegistry` enum so the binding is validated against parsed metadata. This
/// macro is the escape hatch for methods bound by name + arity alone, where pinning an
/// exact signature is fragile (e.g. an internal engine method).
///
/// ```no_run
/// use hao_godot::engine::GodotType;
/// hao_godot::bindings! {
///     ENGINE_GET_MAIN_LOOP: GodotType::Engine, "GetMainLoop" 0;
///     // Node.GetChild(int idx, bool includeInternal = false)
///     NODE_GET_CHILD:       GodotType::Node,   "GetChild"    2;
///     // GD.Print(string), not GD.Print(params object[])
///     GD_PRINT:             GodotType::GD,     "Print"       1 ("System.String");
/// }
/// ```
///
/// Each entry becomes a `pub static Binding` resolved on first use via
/// `find_method_from_loaded`, in the type's assembly (`<Type>.module()`) by its full
/// name (`<Type>.full_name()`), matching the method name and the full parameter count
/// (optional parameters included), and, when given in parentheses, the first
/// parameter's type full name. The registry type must be in scope (a comma separates
/// it from the method name — a `path` fragment can't be followed by a literal).
#[macro_export]
macro_rules! bindings {
    ($($name:ident: $ty:path, $method:literal $param_count:literal $(($first:literal))?;)*) => {
        $(#[doc = concat!(
            "`", stringify!($ty), "::", $method, "`, taking ", stringify!($param_count),
            " parameter(s)", $(", the first a `", $first, "`",)? "."
        )]
        pub static $name: $crate::binding::Binding = {
            const ASSEMBLY: &str = $ty.module();
            const TYPE_NAME: &str = $ty.full_name();
            const METHOD: &str = $method;
            const PARAM_COUNT: i32 = $param_count;
            // SAFETY: the binding names its method by declaring type, name
            // and arity (and parameter types where given); the code calling
            // it picks the `call*` that matches that signature.
            let binding =
                unsafe { $crate::binding::Binding::new(ASSEMBLY, TYPE_NAME, METHOD, PARAM_COUNT) };
            $(
                const FIRST_PARAM: &str = $first;
                let binding = unsafe { binding.with_first_param(FIRST_PARAM) };
            )?
            binding
        };)*
    };
}
