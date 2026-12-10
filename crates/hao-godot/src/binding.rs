//! GodotSharp method bindings resolved at runtime by name + param count.
//!
//! # Declaring bindings
//!
//! Use the [`bindings!`](crate::bindings) macro to declare static bindings.
//! Each entry specifies a fully-qualified C# type, the method name, and the
//! number of parameters (used to disambiguate overloads). The count is the
//! managed method's full parameter list, optional parameters included: C#
//! fills in defaults at the call site, so a caller here must pass them too.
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
//!     hao_godot::bindings! {
//!         GET_POSITION: GodotType::Node2D, "get_Position" 0;
//!         SET_POSITION: GodotType::Node2D, "set_Position" 1;
//!         GET_HEALTH:   GameType::Player,  "get_Health"   0;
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
//! # Calling
//!
//! Pick the call that matches the method's managed signature:
//!
//! - [`call0`](Binding::call0)…[`call3`](Binding::call3) and
//!   [`call_ptr`](Binding::call_ptr) pass and return integers, `bool`s,
//!   enums and object references, all of which use integer registers.
//! - [`call_f32`](Binding::call_f32), [`call_f64`](Binding::call_f64),
//!   [`call_vector2`](Binding::call_vector2),
//!   [`call_vector3`](Binding::call_vector3) and the `call_with_*` calls
//!   handle `float`, `double`, `Vector2` and `Vector3`, which travel in
//!   vector registers. Using an integer call for these reads or passes the
//!   wrong register.
//!
//! For any other shape, transmute [`resolve`](Binding::resolve)'s address to
//! an `extern "C" fn` with the real Rust types.
//!
//! # Resolution
//!
//! Bindings resolve lazily on first use — no build-time dependency on
//! GodotSharp or any game assembly. The resolved pointer is cached in a
//! thread-safe [`OnceLock`] for the process lifetime. Generic method
//! definitions are skipped (GodotSharp declares `GetChild<T>` before
//! `GetChild`), and the first method with the right name and parameter count
//! wins. Overloads with the same count, like `GD.Print(string)` and
//! `GD.Print(params object[])`, are told apart by the first parameter's type
//! ([`Binding::with_first_param`]).
//!
//! Pre-built bindings for common Godot types live in [`engine`](crate::engine).

use std::ffi::c_void;
use std::sync::OnceLock;

use hao_runtime::{Result, Runtime};

/// One GodotSharp method, found by type, name and parameter count the first
/// time it is called and cached after that. Declare these with
/// [`bindings!`](crate::bindings).
pub struct Binding {
    /// The assembly the declaring type lives in, e.g. `"GodotSharp"`.
    pub assembly: &'static str,
    /// Full name of the declaring C# type, e.g. `"Godot.Node2D"`.
    pub type_name: &'static str,
    /// C# method name; property accessors are `get_X`/`set_X`.
    pub method: &'static str,
    /// Number of parameters, not counting `this` and including optional
    /// ones; picks the overload.
    pub param_count: i32,
    /// The first parameter's type full name, e.g. `"System.String"`, for
    /// overloads with the same count; `None` matches any.
    pub first_param: Option<&'static str>,
    cache: OnceLock<usize>,
}

impl Binding {
    /// A binding that isn't resolved yet; usable in a `static`. Prefer the
    /// [`bindings!`](crate::bindings) macro, which fills `assembly` and `type_name`
    /// from a [`GodotType`](crate::engine::GodotType) (or any `TypeRegistry` type).
    pub const fn new(
        assembly: &'static str,
        type_name: &'static str,
        method: &'static str,
        param_count: i32,
    ) -> Self {
        Self {
            assembly,
            type_name,
            method,
            param_count,
            first_param: None,
            cache: OnceLock::new(),
        }
    }

    /// A binding that also requires the first parameter's type (a full name
    /// such as `"System.String"`), to pick between overloads with the same
    /// parameter count.
    pub const fn with_first_param(mut self, first_param: &'static str) -> Self {
        self.first_param = Some(first_param);
        self
    }

    /// The method's native entry point, looked up in the loaded `GodotSharp`
    /// assembly on the first call and cached after that. Fails if the method
    /// isn't found.
    pub fn resolve(&self, rt: &Runtime) -> Result<usize> {
        if let Some(&ptr) = self.cache.get() {
            return Ok(ptr);
        }
        tracing::info!(
            "Binding::resolve: {}::{} ({})",
            self.type_name,
            self.method,
            self.param_count
        );
        let ptr = match self.first_param {
            Some(first) => rt.find_method_from_loaded_typed(
                self.assembly,
                self.type_name,
                self.method,
                self.param_count,
                first,
            ),
            None => rt.find_method_from_loaded(
                self.assembly,
                self.type_name,
                self.method,
                self.param_count,
            ),
        }
        .map(|p| p as usize)?;
        tracing::info!(
            "Binding::resolve: {}::{} -> 0x{:x}",
            self.type_name,
            self.method,
            ptr
        );
        let _ = self.cache.set(ptr);
        Ok(ptr)
    }

    /// Call a method with no arguments (a static method) and return the raw
    /// integer return register.
    pub fn call0(&self, rt: &Runtime) -> Result<u64> {
        let ptr = self.resolve(rt)?;
        Ok(unsafe { hao_runtime::jit::call_native(ptr, &[]) })
    }

    /// Call with one argument, usually `this` for an instance method, and
    /// return the raw integer return register.
    pub fn call1(&self, rt: &Runtime, a: u64) -> Result<u64> {
        let ptr = self.resolve(rt)?;
        Ok(unsafe { hao_runtime::jit::call_native(ptr, &[a]) })
    }

    /// Call with two arguments, usually `this` and one parameter.
    pub fn call2(&self, rt: &Runtime, a: u64, b: u64) -> Result<u64> {
        let ptr = self.resolve(rt)?;
        Ok(unsafe { hao_runtime::jit::call_native(ptr, &[a, b]) })
    }

    /// Call with three arguments, usually `this` and two parameters.
    pub fn call3(&self, rt: &Runtime, a: u64, b: u64, c: u64) -> Result<u64> {
        let ptr = self.resolve(rt)?;
        Ok(unsafe { hao_runtime::jit::call_native(ptr, &[a, b, c]) })
    }

    /// Call with up to six integer/pointer arguments and return the result as
    /// a pointer, for methods returning a managed object.
    pub fn call_ptr(&self, rt: &Runtime, args: &[u64]) -> Result<*const c_void> {
        let ptr = self.resolve(rt)?;
        Ok(unsafe { hao_runtime::jit::call_native(ptr, args) } as *const c_void)
    }

    /// Call the method and read a 4×f32 struct return (e.g. Rect2, Vector4)
    /// from xmm0+xmm1, as x86-64 SysV returns it. Not correct on Windows,
    /// where a 16-byte struct comes back through a hidden buffer.
    pub fn call_f32x4(&self, rt: &Runtime, args: &[u64]) -> Result<[f32; 4]> {
        let ptr = self.resolve(rt)?;
        Ok(unsafe { hao_runtime::jit::call_native_f32x4(ptr, args) })
    }
}

/// Declares bindings with lazy runtime resolution, naming each declaring type by a
/// [`TypeRegistry`](hao::TypeRegistry) variant (checked at compile time) rather than
/// a raw string. Engine types come from [`GodotType`](crate::engine::GodotType); a
/// game's own types come from a registry it declares for its assembly.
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
        pub static $name: $crate::binding::Binding =
            $crate::binding::Binding::new(
                $ty.module(),
                $ty.full_name(),
                $method,
                $param_count,
            )
            $(.with_first_param($first))?;)*
    };
    // Method-registry form: assembly, type full name, method name and arity all come
    // from a `MethodRegistry` variant (the same declaration that resolves against
    // parsed metadata). An optional first-parameter type disambiguates overloads, as
    // in the type form.
    ($($name:ident: $m:path $(, $first:literal)?;)*) => {
        $(#[doc = concat!(
            "`", stringify!($m), "` (declaring type, name and arity from its registry)",
            $(", the first parameter a `", $first, "`",)? "."
        )]
        pub static $name: $crate::binding::Binding =
            $crate::binding::Binding::new(
                $m.declaring().module(),
                $m.declaring().full_name(),
                $m.method_name(),
                $m.param_count(),
            )
            $(.with_first_param($first))?;)*
    };
}
