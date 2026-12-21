//! Unity methods looked up by name and checked against their signature once.
//!
//! A class's methods are declared in one [`unity_class!`] block that names the
//! assembly, namespace and class once; each method expands to a typed Rust
//! function whose resolved [`Method`] is cached in a function-local `static`, so
//! the first call pays the lookup and the rest are a pointer load. A failed
//! lookup is remembered too, until the runtime's
//! [`lookup_generation`](hao_il2cpp_runtime::lookup_generation) moves on, so a
//! method missing from a game costs one lookup rather than one per call. Every block
//! also emits a `check` function that resolves each of its methods eagerly, which
//! [`check_bindings`](crate::check_bindings) aggregates to validate a game.

use std::{marker::PhantomData, sync::OnceLock};

use hao_il2cpp_runtime::{Error, Il2Cpp, Il2CppValue, Method, MethodArgs, Result};

use crate::lookup_cache::FailureCache;

pub(crate) struct Binding<Args, R> {
    assembly: &'static str,
    namespace: &'static str,
    class: &'static str,
    name: &'static str,
    method: OnceLock<Method>,
    failure: FailureCache,
    _marker: PhantomData<fn(Args) -> R>,
}

impl<Args: MethodArgs, R: Il2CppValue> Binding<Args, R> {
    pub const fn new(
        assembly: &'static str,
        namespace: &'static str,
        class: &'static str,
        name: &'static str,
    ) -> Self {
        Self {
            assembly,
            namespace,
            class,
            name,
            method: OnceLock::new(),
            failure: FailureCache::new(),
            _marker: PhantomData,
        }
    }

    /// The overload whose signature matches `Args` and `R`.
    pub fn method(&self) -> Result<Method> {
        if let Some(method) = self.method.get() {
            return Ok(*method);
        }
        let il2cpp = Il2Cpp::get().ok_or_else(|| Error::NotFound("the Il2Cpp runtime".into()))?;
        let method = self.failure.lookup(|| {
            let method = il2cpp
                .class(self.assembly, self.namespace, self.class)?
                .methods()
                .find(|m| m.name() == self.name && m.check_types::<Args, R>().is_ok())
                .ok_or_else(|| {
                    Error::NotFound(format!("{} with matching types", self.describe()))
                })?;
            tracing::trace!(method = %method.signature(), "resolved Unity method");
            Ok(method)
        })?;
        Ok(*self.method.get_or_init(|| method))
    }

    pub fn call(&self, args: Args) -> Result<R> {
        let method = self.method()?;
        Ok(unsafe { method.call_unchecked(args) })
    }

    /// Resolves the method, reporting its [`describe`](Self::describe)d name and
    /// the error into `out` if it is missing or its signature differs.
    pub fn check(&self, out: &mut Vec<(String, Error)>) {
        if let Err(e) = self.method() {
            out.push((self.describe(), e));
        }
    }

    /// `namespace.class::name`, the way [`check_bindings`](crate::check_bindings)
    /// identifies a binding.
    pub fn describe(&self) -> String {
        format!("{}.{}::{}", self.namespace, self.class, self.name)
    }
}

/// Declares the Unity methods of one class, each as a typed Rust function.
///
/// Two forms. The first adds methods to a Rust receiver type (`impl $recv`); the
/// receiver is also the managed `this` of instance methods. The second emits free
/// functions for a class with no handle of its own (engine globals like `Time`).
/// Both name the assembly, namespace and class once, and generate a `check`
/// function resolving every method for [`check_bindings`](crate::check_bindings).
///
/// ```ignore
/// unity_class! {
///     Transform => "UnityEngine.CoreModule" "UnityEngine" "Transform"; check transform_check;
///     /// World-space position.
///     pub fn position(&self) -> Vector3 = "get_position";
///     pub fn set_position(&self, position: Vector3) -> () = "set_position";
///     pub static fn find_in_scene(name: Il2CppString) -> GameObject = "Find";
///     hook fn fire_on_post_render(Transform) -> () = "SomeNativeCallback";
/// }
///
/// unity_class! {
///     fns "UnityEngine.CoreModule" "UnityEngine" "Time"; check time_check;
///     pub fn delta() -> f32 = "get_deltaTime";
/// }
/// ```
///
/// The method kinds:
/// - `fn name(&self, a: A, ...) -> R` — an instance method; the receiver is
///   prepended to the managed argument list.
/// - `static fn name(a: A, ...) -> R` — a static method (no `this`). In the
///   `fns` form every method is static, so `static` is implied and omitted.
/// - `hook fn name(A, ...) -> R` — resolves to the [`Method`] (for
///   [`hook`](hao_il2cpp_runtime::Method::hook)) rather than calling it; the
///   argument types are listed without names.
///
/// The return type is always written explicitly, `-> ()` included. A method may
/// carry a visibility (`pub`, `pub(crate)`) and doc/attributes; a raw method that
/// a hand-written wrapper refines is usually `pub(crate)`.
macro_rules! unity_class {
    // --- Methods on a receiver type ------------------------------------------
    (
        $recv:ty => $asm:literal $ns:literal $class:literal; check $check:ident;
        $($body:tt)*
    ) => {
        impl $recv {
            $crate::binding::unity_class!(@method ($recv) ($asm $ns $class) $($body)*);
        }

        pub(crate) fn $check(
            out: &mut ::std::vec::Vec<(::std::string::String, $crate::runtime::Error)>,
        ) {
            $crate::binding::unity_class!(@check ($recv) ($asm $ns $class) (out) $($body)*);
        }
    };

    // --- Free functions for a class with no handle ---------------------------
    (
        fns $asm:literal $ns:literal $class:literal; check $check:ident;
        $($body:tt)*
    ) => {
        $crate::binding::unity_class!(@free ($asm $ns $class) $($body)*);

        pub(crate) fn $check(
            out: &mut ::std::vec::Vec<(::std::string::String, $crate::runtime::Error)>,
        ) {
            $crate::binding::unity_class!(@free_check ($asm $ns $class) (out) $($body)*);
        }
    };

    // === receiver-type method expansion ======================================
    // instance method: receiver becomes the first managed argument
    (@method ($recv:ty) ($asm:literal $ns:literal $class:literal)
        $(#[$attr:meta])* $vis:vis fn $name:ident(&self $(, $arg:ident: $argty:ty)* $(,)?) -> $ret:ty = $managed:literal;
        $($rest:tt)*
    ) => {
        $(#[$attr])*
        $vis fn $name(&self $(, $arg: $argty)*) -> $crate::runtime::Result<$ret> {
            static B: $crate::binding::Binding<($recv, $($argty,)*), $ret> =
                $crate::binding::Binding::new($asm, $ns, $class, $managed);
            B.call((*self, $($arg,)*))
        }
        $crate::binding::unity_class!(@method ($recv) ($asm $ns $class) $($rest)*);
    };
    // static method on the receiver type
    (@method ($recv:ty) ($asm:literal $ns:literal $class:literal)
        $(#[$attr:meta])* $vis:vis static fn $name:ident($($arg:ident: $argty:ty),* $(,)?) -> $ret:ty = $managed:literal;
        $($rest:tt)*
    ) => {
        $(#[$attr])*
        $vis fn $name($($arg: $argty),*) -> $crate::runtime::Result<$ret> {
            static B: $crate::binding::Binding<($($argty,)*), $ret> =
                $crate::binding::Binding::new($asm, $ns, $class, $managed);
            B.call(($($arg,)*))
        }
        $crate::binding::unity_class!(@method ($recv) ($asm $ns $class) $($rest)*);
    };
    // hook: resolve to the Method rather than calling it
    (@method ($recv:ty) ($asm:literal $ns:literal $class:literal)
        $(#[$attr:meta])* $vis:vis hook fn $name:ident($($argty:ty),* $(,)?) -> $ret:ty = $managed:literal;
        $($rest:tt)*
    ) => {
        $(#[$attr])*
        $vis fn $name() -> $crate::runtime::Result<$crate::runtime::Method> {
            static B: $crate::binding::Binding<($($argty,)*), $ret> =
                $crate::binding::Binding::new($asm, $ns, $class, $managed);
            B.method()
        }
        $crate::binding::unity_class!(@method ($recv) ($asm $ns $class) $($rest)*);
    };
    (@method ($recv:ty) ($asm:literal $ns:literal $class:literal)) => {};

    // === free-function expansion =============================================
    (@free ($asm:literal $ns:literal $class:literal)
        $(#[$attr:meta])* $vis:vis fn $name:ident($($arg:ident: $argty:ty),* $(,)?) -> $ret:ty = $managed:literal;
        $($rest:tt)*
    ) => {
        $(#[$attr])*
        $vis fn $name($($arg: $argty),*) -> $crate::runtime::Result<$ret> {
            static B: $crate::binding::Binding<($($argty,)*), $ret> =
                $crate::binding::Binding::new($asm, $ns, $class, $managed);
            B.call(($($arg,)*))
        }
        $crate::binding::unity_class!(@free ($asm $ns $class) $($rest)*);
    };
    (@free ($asm:literal $ns:literal $class:literal)
        $(#[$attr:meta])* $vis:vis hook fn $name:ident($($argty:ty),* $(,)?) -> $ret:ty = $managed:literal;
        $($rest:tt)*
    ) => {
        $(#[$attr])*
        $vis fn $name() -> $crate::runtime::Result<$crate::runtime::Method> {
            static B: $crate::binding::Binding<($($argty,)*), $ret> =
                $crate::binding::Binding::new($asm, $ns, $class, $managed);
            B.method()
        }
        $crate::binding::unity_class!(@free ($asm $ns $class) $($rest)*);
    };
    (@free ($asm:literal $ns:literal $class:literal)) => {};

    // === check expansion: resolve each method, report failures ===============
    // the receiver-type form reuses the same argument grammar as @method
    (@check ($recv:ty) ($asm:literal $ns:literal $class:literal) ($out:ident)
        $(#[$attr:meta])* $vis:vis fn $name:ident(&self $(, $arg:ident: $argty:ty)* $(,)?) -> $ret:ty = $managed:literal;
        $($rest:tt)*
    ) => {
        $crate::binding::Binding::<($recv, $($argty,)*), $ret>::new($asm, $ns, $class, $managed).check($out);
        $crate::binding::unity_class!(@check ($recv) ($asm $ns $class) ($out) $($rest)*);
    };
    (@check ($recv:ty) ($asm:literal $ns:literal $class:literal) ($out:ident)
        $(#[$attr:meta])* $vis:vis static fn $name:ident($($arg:ident: $argty:ty),* $(,)?) -> $ret:ty = $managed:literal;
        $($rest:tt)*
    ) => {
        $crate::binding::Binding::<($($argty,)*), $ret>::new($asm, $ns, $class, $managed).check($out);
        $crate::binding::unity_class!(@check ($recv) ($asm $ns $class) ($out) $($rest)*);
    };
    (@check ($recv:ty) ($asm:literal $ns:literal $class:literal) ($out:ident)
        $(#[$attr:meta])* $vis:vis hook fn $name:ident($($argty:ty),* $(,)?) -> $ret:ty = $managed:literal;
        $($rest:tt)*
    ) => {
        $crate::binding::Binding::<($($argty,)*), $ret>::new($asm, $ns, $class, $managed).check($out);
        $crate::binding::unity_class!(@check ($recv) ($asm $ns $class) ($out) $($rest)*);
    };
    (@check ($recv:ty) ($asm:literal $ns:literal $class:literal) ($out:ident)) => {};

    // free-function check
    (@free_check ($asm:literal $ns:literal $class:literal) ($out:ident)
        $(#[$attr:meta])* $vis:vis fn $name:ident($($arg:ident: $argty:ty),* $(,)?) -> $ret:ty = $managed:literal;
        $($rest:tt)*
    ) => {
        $crate::binding::Binding::<($($argty,)*), $ret>::new($asm, $ns, $class, $managed).check($out);
        $crate::binding::unity_class!(@free_check ($asm $ns $class) ($out) $($rest)*);
    };
    (@free_check ($asm:literal $ns:literal $class:literal) ($out:ident)
        $(#[$attr:meta])* $vis:vis hook fn $name:ident($($argty:ty),* $(,)?) -> $ret:ty = $managed:literal;
        $($rest:tt)*
    ) => {
        $crate::binding::Binding::<($($argty,)*), $ret>::new($asm, $ns, $class, $managed).check($out);
        $crate::binding::unity_class!(@free_check ($asm $ns $class) ($out) $($rest)*);
    };
    (@free_check ($asm:literal $ns:literal $class:literal) ($out:ident)) => {};
}

pub(crate) use unity_class;
