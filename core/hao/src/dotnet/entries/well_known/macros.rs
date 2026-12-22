//! The table macros for this module (the `WellKnown` type aggregate comes from
//! `#[derive(NamespaceRegistry)]` on `WellKnownNamespace`, in `namespaces.rs`):
//! - `well_known_methods!` (with its `wk_sig_type!`/`wk_is_instance!`
//!   helpers) generates `WellKnownMethod` and the per-type method sub-enums,
//!   as static metadata.

/// Expands a well-known assembly's public-key token keyword to its 8 bytes.
/// `Microsoft` is `b03f5f7f11d50a3a` (Microsoft's key), the token almost every
/// .NET (Core) `System.*` reference assembly carries; `Ecma` is
/// `b77a5c561934e089` (the ECMA key), .NET Framework's `mscorlib` and core
/// libraries; `NetStandard` is `cc7b13ffcd2ddd51`, `netstandard`'s; and
/// `CoreLib` is CoreCLR's `System.Private.CoreLib`.
macro_rules! wk_module_token {
    (Microsoft) => {
        [0xb0, 0x3f, 0x5f, 0x7f, 0x11, 0xd5, 0x0a, 0x3a]
    };
    (Ecma) => {
        [0xb7, 0x7a, 0x5c, 0x56, 0x19, 0x34, 0xe0, 0x89]
    };
    (NetStandard) => {
        [0xcc, 0x7b, 0x13, 0xff, 0xcd, 0x2d, 0xdd, 0x51]
    };
    (CoreLib) => {
        [0x7c, 0xec, 0x85, 0xd7, 0xbe, 0xa7, 0x79, 0x8e]
    };
}

/// Generates [`WellKnownModule`] (one variant per well-known assembly) and its
/// `assembly_name`/`public_key_token` impls from a declarative table. Each row
/// is `Variant => "Assembly.Name" : <TokenKeyword>` (see [`wk_module_token!`]).
macro_rules! well_known_modules {
    ( $( $variant:ident => $name:literal : $token:ident ),+ $(,)? ) => {
        /// A well-known .NET assembly a module references. Carries the stable
        /// assembly name and public-key token; the version is version-dependent
        /// and supplied separately (see [`AssemblyName`] impls, e.g.
        /// `(WellKnownModule, Version)`).
        #[allow(non_camel_case_types)]
        #[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, EnumString, IntoStaticStr)]
        #[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
        pub enum WellKnownModule {
            $(
                #[doc = concat!("`", $name, "`")]
                $variant,
            )+
        }

        impl WellKnownModule {
            /// The assembly's simple name, e.g. `"System.Runtime"`.
            pub fn assembly_name(&self) -> &'static str {
                match self {
                    $( Self::$variant => $name, )+
                }
            }

            /// The well-known assembly with simple name `name`, if it is one.
            pub fn from_assembly_name(name: &str) -> Option<Self> {
                match name {
                    $( $name => Some(Self::$variant), )+
                    _ => None,
                }
            }

            /// The assembly's 8-byte public-key token (stable across .NET versions).
            pub fn public_key_token(&self) -> [u8; 8] {
                match self {
                    $( Self::$variant => wk_module_token!($token), )+
                }
            }
        }
    };
}

/// Declares the well-known method vocabulary: a table of method groups, one per
/// declaring type, each listing methods with their .NET name and signature.
///
/// ```ignore
/// well_known_methods! {
///     // Group(SubEnum) on <declaring type> => { .. }  (any Into<WellKnown>: a
///     // sub-enum variant like `SystemType::Console`, or a full `WellKnown::..`)
///     Console(ConsoleMethod) on SystemType::Console => {
///         // Variant = Static|Instance "<.NET name>" (<params>) -> <ret>;
///         WriteLineStr = Static "WriteLine" (string) -> void;
///         ReadLine     = Static "ReadLine"  ()       -> string;
///     }
///     Object(ObjectMethod) on SystemType::Object => {
///         GetType = Instance "GetType" () -> { SystemType::Type };
///     }
/// }
/// ```
///
/// A group:
///
/// - `Group(SubEnum)` becomes the variant `WellKnownMethod::Group(SubEnum)` and
///   the per-type enum `SubEnum` (`ConsoleMethod`), whose variants are the
///   group's methods. A bare `SubEnum` value converts into `WellKnownMethod`.
/// - an optional `<T, ..>` right after `Group(SubEnum)` names the **declaring
///   type's** generic parameters, referenced in signatures by `(typegeneric T)`
///   (e.g. `IEnumeratorT(IEnumeratorTMethod)<T> on SystemCollectionsGenericType::IEnumerator_1`).
/// - `on <expr>` is the declaring type: anything `Into<WellKnown>`, so a bare
///   sub-enum variant (`SystemType::Console`) or a full
///   [`WellKnown`](crate::dotnet::entries::well_known::WellKnown) expression.
///   The assembly it lives in comes from the type
///   ([`WellKnown::module`](crate::dotnet::entries::well_known::WellKnown::module)).
///
/// A method: `Variant<T, ..> = Static|Instance "<.NET name>" (<param>, ..) -> <ret>;`,
/// where `<.NET name>` is the metadata name (`"get_Name"` for a property
/// getter, `".ctor"` for a constructor, which is `Instance`). The optional
/// `<T, ..>` names the **method's** generic parameters (referenced by
/// `(generic T)`) and becomes the signature's `generic_param_count`. Each
/// parameter and the return type is one token tree, expanded by `wk_sig_type!`
/// into a `WellKnownSigType`:
///
/// - primitives: `void`, `bool`, `char`, `i8`, `i16`, `i32`, `i64`, `u8`, `u16`,
///   `u32`, `u64`, `f32`, `f64`, `nint`
/// - `string`, `object`
/// - a class type: `{ SystemType::Object }` (or a full `{ WellKnown::.. }`)
/// - a value type: `(valuetype { SystemType::.. })`
/// - an array: `[<any of these>]`, e.g. `[object]` or `[{ WellKnown::... }]`
/// - a method generic param: `(generic T)`; a type generic param: `(typegeneric T)`
/// - a generic instantiation: `(inst { OpenType } arg0 arg1 ..)`, e.g.
///   `(inst { SystemCollectionsGenericType::IEnumerator_1 } (typegeneric T))`
///
/// Builds the [`WellKnownMethod`] aggregate from the per-type method sub-enums (each
/// a `#[derive(MethodRegistry)]`). Each entry is `Group(SubEnum) on <declaring expr>`;
/// the sub-enum provides `method_name`/`is_instance`/`param_count`/
/// `generic_param_count`/`from_name` and `From<SubEnum> for WellKnownMethod` (via its
/// `#[registry(member_of = WellKnownMethod::Group)]`).
macro_rules! well_known_methods_aggregate {
    ( $( $group:ident($sub:ident) on $declaring:expr ),+ $(,)? ) => {
        /// A common BCL method, keyed by declaring type. Each variant wraps a
        /// per-type method sub-enum, e.g.
        /// `WellKnownMethod::Console(ConsoleMethod::WriteLineStr)`.
        #[derive(Debug, Copy, Clone, PartialEq, Eq)]
        #[cfg_attr(feature = "reflect", derive(facet::Facet), repr(C))]
        pub enum WellKnownMethod {
            $(
                #[doc = concat!("A method of `", stringify!($group), "`.")]
                $group($sub),
            )+
        }

        impl WellKnownMethod {
            /// The declaring type, as a [`WellKnown`] (which is itself a `TypeName`).
            pub fn declaring(self) -> WellKnown {
                match self { $( Self::$group(_) => $declaring.into(), )+ }
            }

            /// The namespace of the declaring type.
            pub fn namespace(self) -> crate::dotnet::entries::well_known::WellKnownNamespace {
                self.declaring().namespace()
            }

            /// The .NET method name, e.g. `"WriteLine"`, `".ctor"`, or `"get_Name"`.
            pub fn method_name(self) -> &'static str {
                match self { $( Self::$group(m) => m.method_name(), )+ }
            }

            /// Whether the method is an instance method (vs. static). Constructors
            /// are instance methods.
            pub fn is_instance(self) -> bool {
                match self { $( Self::$group(m) => m.is_instance(), )+ }
            }

            /// The number of declared parameters (`this` not counted).
            pub fn param_count(self) -> i32 {
                match self { $( Self::$group(m) => m.param_count(), )+ }
            }

            /// The method's generic parameter count (0 for a non-generic method).
            pub fn generic_param_count(self) -> u32 {
                match self { $( Self::$group(m) => m.generic_param_count(), )+ }
            }

            /// The method's `MethodSig`, with named signature types resolved against
            /// `module` (needed for the instantiated/generic import form).
            pub fn method_sig(
                self,
                module: &mut crate::Module,
            ) -> crate::error::Result<crate::dotnet::signature::MethodSig> {
                match self { $( Self::$group(m) => m.method_sig(module), )+ }
            }

            /// Imports the method as a callable [`ManagedMethod`](crate::dotnet::il::ManagedMethod)
            /// (with its catalog call kind), instantiated for `type_args` (the
            /// declaring type's) and `method_args` (the method's own); either may
            /// be empty. See [`Module::import_instantiated_method`](crate::Module::import_instantiated_method).
            pub fn import_instantiated(
                self,
                module: &mut crate::Module,
                type_args: &[crate::dotnet::signature::TypeSig],
                method_args: &[crate::dotnet::signature::TypeSig],
            ) -> crate::error::Result<crate::dotnet::il::ManagedMethod> {
                match self {
                    $( Self::$group(m) => m.import_instantiated(module, type_args, method_args), )+
                }
            }

            /// The lookups of the groups declared on `declaring`, in catalog
            /// order. The table from declaring type to its groups is built on
            /// first use, so a lookup tries only the groups of that type.
            fn groups_declared_on(declaring: WellKnown) -> &'static [WellKnownMethodGroup] {
                static GROUPS: ::std::sync::OnceLock<
                    ::std::collections::HashMap<WellKnown, ::std::vec::Vec<WellKnownMethodGroup>>,
                > = ::std::sync::OnceLock::new();
                GROUPS
                    .get_or_init(|| {
                        let mut groups: ::std::collections::HashMap<
                            WellKnown,
                            ::std::vec::Vec<WellKnownMethodGroup>,
                        > = ::std::collections::HashMap::new();
                        $(
                            groups.entry($declaring.into()).or_default().push(WellKnownMethodGroup {
                                from_name: |name| $sub::from_name(name).map(WellKnownMethod::$group),
                                from_name_and_params: |name, params| {
                                    $sub::from_name_and_params(name, params)
                                        .map(WellKnownMethod::$group)
                                },
                                from_name_and_signature: |name, params, ret| {
                                    $sub::from_name_and_signature(name, params, ret)
                                        .map(WellKnownMethod::$group)
                                },
                            });
                        )+
                        groups
                    })
                    .get(&declaring)
                    .map_or(&[], ::std::vec::Vec::as_slice)
            }

            /// The well-known method declared on `declaring` with the given `name`
            /// and parameter types — the method-level analogue of
            /// [`WellKnown::from_full_name`]. `None` unless an overload's parameters
            /// match: a same-named overload the catalog doesn't list is not it.
            pub fn from_declaring_name_and_params(
                declaring: WellKnown,
                name: &str,
                params: &[crate::dotnet::signature::TypeSig],
            ) -> Option<WellKnownMethod> {
                Self::groups_declared_on(declaring)
                    .iter()
                    .find_map(|group| (group.from_name_and_params)(name, params))
            }

            /// As [`Self::from_declaring_name_and_params`], and among overloads
            /// differing only in their return type, the one returning `ret`.
            pub fn from_declaring_name_and_signature(
                declaring: WellKnown,
                name: &str,
                params: &[crate::dotnet::signature::TypeSig],
                ret: &crate::dotnet::signature::TypeSig,
            ) -> Option<WellKnownMethod> {
                Self::groups_declared_on(declaring)
                    .iter()
                    .find_map(|group| (group.from_name_and_signature)(name, params, ret))
            }

            /// The first method of `declaring` named `name`, whatever its
            /// parameters (overloads collapse to the first declared; see
            /// [`Self::from_declaring_name_and_params`] for the exact overload).
            pub fn from_declaring_and_name(
                declaring: WellKnown,
                name: &str,
            ) -> Option<WellKnownMethod> {
                Self::groups_declared_on(declaring)
                    .iter()
                    .find_map(|group| (group.from_name)(name))
            }
        }

        /// One group's lookups, each giving the group's method as a
        /// [`WellKnownMethod`].
        struct WellKnownMethodGroup {
            from_name: fn(&str) -> Option<WellKnownMethod>,
            from_name_and_params:
                fn(&str, &[crate::dotnet::signature::TypeSig]) -> Option<WellKnownMethod>,
            from_name_and_signature: fn(
                &str,
                &[crate::dotnet::signature::TypeSig],
                &crate::dotnet::signature::TypeSig,
            ) -> Option<WellKnownMethod>,
        }

        impl ::core::convert::From<WellKnownMethod> for crate::dotnet::entries::well_known::WellKnownNamespace {
            fn from(method: WellKnownMethod) -> Self {
                method.namespace()
            }
        }

        impl crate::dotnet::entries::well_known::MethodRegistry for WellKnownMethod {
            type Declaring = WellKnown;

            fn declaring(&self) -> WellKnown {
                WellKnownMethod::declaring(*self)
            }

            fn method_name(&self) -> &'static str {
                WellKnownMethod::method_name(*self)
            }

            fn is_instance(&self) -> bool {
                WellKnownMethod::is_instance(*self)
            }

            fn param_count(&self) -> i32 {
                WellKnownMethod::param_count(*self)
            }

            fn generic_param_count(&self) -> u32 {
                WellKnownMethod::generic_param_count(*self)
            }

            fn from_declaring_name_and_params(
                declaring: WellKnown,
                name: &str,
                params: &[crate::dotnet::signature::TypeSig],
            ) -> Option<WellKnownMethod> {
                WellKnownMethod::from_declaring_name_and_params(declaring, name, params)
            }

            fn from_declaring_name_and_signature(
                declaring: WellKnown,
                name: &str,
                params: &[crate::dotnet::signature::TypeSig],
                ret: &crate::dotnet::signature::TypeSig,
            ) -> Option<WellKnownMethod> {
                WellKnownMethod::from_declaring_name_and_signature(declaring, name, params, ret)
            }
        }

        // The aggregate imports by dispatching to the wrapped sub-enum's derived
        // `RegistryImport`, so `import_well_known_method` goes through one path.
        impl crate::dotnet::entries::well_known::RegistryImport for WellKnownMethod {
            type Imported = crate::dotnet::il::ManagedMethod;
            fn import_into(
                self,
                module: &mut crate::Module,
            ) -> crate::error::Result<Self::Imported> {
                match self {
                    $( Self::$group(m) =>
                        crate::dotnet::entries::well_known::RegistryImport::import_into(m, module), )+
                }
            }
        }
    };
}
