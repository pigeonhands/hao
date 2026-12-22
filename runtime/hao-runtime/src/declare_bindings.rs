//! [`bindings!`](crate::bindings): [`Binding`](crate::Binding) statics
//! declared by registry type instead of by strings.

/// Declares [`Binding`](crate::Binding) statics, naming each declaring type by
/// a `hao::TypeRegistry` variant (checked at compile time) rather than by
/// assembly and type-name strings. Each entry becomes a `pub static`, resolved
/// on its first call in the type's assembly (`<Type>.module()`) by its full
/// name (`<Type>.full_name()`).
///
/// An entry takes one of four forms, which can be mixed in one block:
///
/// | Entry | The method is found by |
/// |---|---|
/// | `NAME: Type::Variant, "Method" 2;` | name and parameter count (optional parameters included) |
/// | `NAME: Type::Variant, "Method" 1 ("System.String");` | name, parameter count and the first parameter's type |
/// | `NAME: Type::Variant, "Method" ("Ns.A", "Ns.B");` | name and every parameter's type |
/// | `NAME: MethodRegistryType::Variant;` | declaring type, name and parameter count of a `hao::MethodRegistry` variant |
///
/// Parameter types are full names (`"System.Int32"`) or C# keywords (`"int"`).
/// Attributes before an entry (doc comments, `#[cfg]`) go on its static, after
/// a generated line saying what it binds.
///
/// The registry types must be in scope where the macro is used, and the crate
/// using it needs `hao` for them. Both backends resolve all four forms.
///
/// # Safety of the generated statics
/// The macro makes the promise [`Binding::new`](crate::Binding::new) asks for:
/// that the code calling each static picks the `call*` method matching the
/// bound method's signature. Declare a binding next to the wrapper that calls
/// it.
///
/// ```no_run
/// mod environment {
///     use hao_runtime::{Result, Runtime};
///
///     #[derive(hao::TypeRegistry, Clone, Copy)]
///     #[registry(namespace = "System", assembly = "System.Private.CoreLib")]
///     pub enum CoreType {
///         Environment,
///         Math,
///     }
///
///     hao_runtime::bindings! {
///         /// `Environment.ProcessorCount`.
///         PROCESSOR_COUNT: CoreType::Environment, "get_ProcessorCount" 0;
///         // `Math.Abs(int)`, not one of its other one-parameter overloads.
///         ABS: CoreType::Math, "Abs" 1 ("System.Int32");
///         // `Math.Max(int, int)`.
///         MAX: CoreType::Math, "Max" ("int", "int");
///     }
///
///     pub fn processor_count(runtime: &Runtime) -> Result<i32> {
///         Ok(PROCESSOR_COUNT.call0(runtime)? as i32)
///     }
///
///     pub fn max(runtime: &Runtime, left: i32, right: i32) -> Result<i32> {
///         Ok(MAX.call2(runtime, left as u64, right as u64)? as i32)
///     }
/// }
/// ```
#[macro_export]
macro_rules! bindings {
    () => {};
    // Name, parameter count and the first parameter's type.
    (
        $(#[$attribute:meta])*
        $name:ident: $declaring_type:path, $method:literal $param_count:literal ($first_param:literal);
        $($rest:tt)*
    ) => {
        #[doc = concat!(
            "`", stringify!($declaring_type), "::", $method, "`, taking ",
            stringify!($param_count), " parameter(s), the first a `", $first_param, "`.\n\n"
        )]
        $(#[$attribute])*
        pub static $name: $crate::binding::Binding = {
            const ASSEMBLY: &str = $declaring_type.module();
            const TYPE_NAME: &str = $declaring_type.full_name();
            // SAFETY: the binding names its method by declaring type, name,
            // arity and first parameter type; the code calling it picks the
            // `call*` that matches that signature.
            unsafe {
                $crate::binding::Binding::new(ASSEMBLY, TYPE_NAME, $method, $param_count)
                    .with_first_param($first_param)
            }
        };
        $crate::bindings! { $($rest)* }
    };
    // Name and parameter count.
    (
        $(#[$attribute:meta])*
        $name:ident: $declaring_type:path, $method:literal $param_count:literal;
        $($rest:tt)*
    ) => {
        #[doc = concat!(
            "`", stringify!($declaring_type), "::", $method, "`, taking ",
            stringify!($param_count), " parameter(s).\n\n"
        )]
        $(#[$attribute])*
        pub static $name: $crate::binding::Binding = {
            const ASSEMBLY: &str = $declaring_type.module();
            const TYPE_NAME: &str = $declaring_type.full_name();
            // SAFETY: the binding names its method by declaring type, name
            // and arity; the code calling it picks the `call*` that matches
            // that signature.
            unsafe { $crate::binding::Binding::new(ASSEMBLY, TYPE_NAME, $method, $param_count) }
        };
        $crate::bindings! { $($rest)* }
    };
    // Name and every parameter's type.
    (
        $(#[$attribute:meta])*
        $name:ident: $declaring_type:path, $method:literal ($($param:literal),* $(,)?);
        $($rest:tt)*
    ) => {
        #[doc = concat!(
            "`", stringify!($declaring_type), "::", $method, "(", $($param, ", ",)* ")`.\n\n"
        )]
        $(#[$attribute])*
        pub static $name: $crate::binding::Binding = {
            const ASSEMBLY: &str = $declaring_type.module();
            const TYPE_NAME: &str = $declaring_type.full_name();
            const PARAMS: &[&str] = &[$($param),*];
            // SAFETY: the binding names its method by declaring type, name
            // and parameter types; the code calling it picks the `call*`
            // that matches that signature.
            unsafe {
                $crate::binding::Binding::new(ASSEMBLY, TYPE_NAME, $method, PARAMS.len() as i32)
                    .with_params(PARAMS)
            }
        };
        $crate::bindings! { $($rest)* }
    };
    // Everything from a `MethodRegistry` variant.
    (
        $(#[$attribute:meta])*
        $name:ident: $method_variant:path;
        $($rest:tt)*
    ) => {
        #[doc = concat!(
            "`", stringify!($method_variant),
            "` (declaring type, name and parameter count from its registry).\n\n"
        )]
        $(#[$attribute])*
        pub static $name: $crate::binding::Binding = {
            const ASSEMBLY: &str = $method_variant.declaring().module();
            const TYPE_NAME: &str = $method_variant.declaring().full_name();
            const METHOD: &str = $method_variant.method_name();
            const PARAM_COUNT: i32 = $method_variant.param_count();
            // SAFETY: the binding names its method by the registry's
            // declaring type, name and arity; the code calling it picks the
            // `call*` that matches that signature.
            unsafe { $crate::binding::Binding::new(ASSEMBLY, TYPE_NAME, METHOD, PARAM_COUNT) }
        };
        $crate::bindings! { $($rest)* }
    };
}
