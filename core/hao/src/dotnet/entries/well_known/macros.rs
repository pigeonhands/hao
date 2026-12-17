//! The table macros for this module:
//! - `well_known_namespaces!` generates the central `WellKnown` aggregate from
//!   the namespace table; each sub-enum (in `types.rs`) carries its own
//!   namespace/assembly/naming via `#[derive(TypeRegistry)]`.
//! - `well_known_methods!` (with its `wk_sig_type!`/`wk_is_instance!`
//!   helpers) generates `WellKnownMethod` and the per-type method sub-enums,
//!   as static metadata.

/// Builds the central [`WellKnown`](crate::dotnet::entries::well_known::WellKnown)
/// aggregate from the namespace table: one enum variant per namespace sub-enum
/// (plus nested types), and the cross-namespace dispatch (`from_full_name`,
/// `full_name`, `namespace`, `type_name`, `module`, nesting). Each sub-enum lists
/// its own types and carries their namespace/assembly/value-type-ness via
/// `#[derive(TypeRegistry)]` (in `types.rs`), so this macro delegates naming to
/// `from_type_name`/`name`/`metadata_name`/`module` rather than generating them.
///
/// ```ignore
/// well_known_namespaces! {
///     // "<namespace>" => Variant(SubEnum) [nested { Enclosing => NVariant(NSub), .. }]
///     "System" => System(SystemType),
///     "System.Reflection" => SystemReflection(SystemReflectionType),
/// }
/// ```
macro_rules! well_known_namespaces {
    ( $(
        $ns:literal => $variant:ident($sub:ident)
            $( nested { $( $encl:ident => $nvariant:ident($nsub:ident) ),+ $(,)? } )?
    ),+ $(,)? ) => {
        /// A well-known .NET type, grouped by namespace. `full_name`,
        /// `type_name` and the sub-enums' `name` strip the generic arity suffix
        /// (``Nullable`1`` -> `Nullable`); `from_full_name` expects it.
        #[derive(Debug, Copy, Clone, PartialEq)]
        #[cfg_attr(feature = "reflect", derive(facet::Facet), repr(C))]
        pub enum WellKnown {
            $(
                #[doc = concat!("A type in the `", $ns, "` namespace.")]
                $variant($sub),
                $( $(
                    #[doc = concat!("A type nested in a `", $ns, "` type.")]
                    $nvariant($nsub),
                )+ )?
            )+
        }

        impl WellKnown {
            /// The well-known type `namespace.name`, if hao knows it. A generic
            /// type's `name` must carry its arity suffix, as in metadata (``List`1``).
            pub fn from_full_name(namespace: &str, name: &str) -> Option<Self> {
                Some(match namespace {
                    $( $ns => Self::$variant($sub::from_type_name(name)?), )+
                    _ => return None,
                })
            }

            /// The enclosing type of a nested well-known type, or `None` for a
            /// top-level (namespace) type.
            pub fn enclosing(&self) -> Option<WellKnown> {
                match self {
                    $(
                        Self::$variant(_) => None,
                        $( $( Self::$nvariant(_) => Some(WellKnown::$variant($sub::$encl)), )+ )?
                    )+
                }
            }

            /// The nested well-known type named `name` inside `parent`, if hao
            /// knows it — the nested analogue of [`from_full_name`](Self::from_full_name).
            pub fn from_nested(parent: WellKnown, name: &str) -> Option<WellKnown> {
                match parent {
                    $( $( $(
                        WellKnown::$variant($sub::$encl) =>
                            $nsub::from_type_name(name).map(WellKnown::$nvariant),
                    )+ )? )+
                    _ => None,
                }
            }

            /// Identity — the const counterpart of `From`/`Into`, so a `WellKnown`
            /// and a bare sub-enum variant are interchangeable in the static
            /// method-signature tables (which need a const, not a trait call).
            pub const fn to_well_known(self) -> WellKnown {
                self
            }

            /// The `(namespace, name)` pair as it appears in metadata, with a
            /// generic type's arity suffix: `("System", "Nullable`1")`.
            pub fn metadata_full_name(&self) -> (&'static str, &'static str) {
                match self {
                    $(
                        Self::$variant(ty) => ($ns, ty.metadata_name()),
                        $( $( Self::$nvariant(ty) => ("", ty.metadata_name()), )+ )?
                    )+
                }
            }

            /// The `(namespace, name)` pair for display, without the arity
            /// suffix: `("System", "Nullable")`.
            pub fn full_name(&self) -> (&'static str, &'static str) {
                match self {
                    $(
                        Self::$variant(ty) => ($ns, ty.name()),
                        $( $( Self::$nvariant(ty) => ("", ty.name()), )+ )?
                    )+
                }
            }

            /// The namespace, e.g. `"System"`.
            pub fn namespace(&self) -> &'static str {
                self.full_name().0
            }

            /// The type name without arity, e.g. `"Nullable"`.
            pub fn type_name(&self) -> &'static str {
                self.full_name().1
            }

            /// The well-known (.NET reference) assembly this type lives in —
            /// delegated to each sub-enum's `#[derive(TypeRegistry)]` `module()`
            /// (which carries any per-type `#[registry(module = ..)]` override).
            pub fn module(&self) -> WellKnownModule {
                match self {
                    $(
                        Self::$variant(ty) => ty.module(),
                        $( $( Self::$nvariant(ty) => ty.module(), )+ )?
                    )+
                }
            }
        }

        impl crate::dotnet::entries::well_known::TypeName for WellKnown {
            fn type_name(&self) -> (::std::borrow::Cow<'_, str>, ::std::borrow::Cow<'_, str>) {
                let (namespace, name) = self.metadata_full_name();
                (::std::borrow::Cow::Borrowed(namespace), ::std::borrow::Cow::Borrowed(name))
            }

            /// Delegated to each sub-enum's `#[derive(TypeRegistry)]` value-type flag.
            fn is_value_type(&self) -> bool {
                match self {
                    $(
                        Self::$variant(ty) =>
                            <$sub as crate::dotnet::entries::well_known::TypeName>::is_value_type(ty),
                        $( $(
                            Self::$nvariant(ty) =>
                                <$nsub as crate::dotnet::entries::well_known::TypeName>::is_value_type(ty),
                        )+ )?
                    )+
                }
            }
        }

        // The variant↔sub-enum binding lives only here (the namespace table), so a
        // `#[derive(TypeRegistry)]` sub-enum needs no `well_known = ..` attribute:
        // its `to_well_known()` / `From<Self> for WellKnown` are generated from it.
        $(
            impl $sub {
                /// This type as a [`WellKnown`] — the const counterpart of `From`,
                /// for the static method-signature tables.
                pub const fn to_well_known(self) -> WellKnown {
                    WellKnown::$variant(self)
                }
            }
            impl ::core::convert::From<$sub> for WellKnown {
                fn from(ty: $sub) -> Self {
                    WellKnown::$variant(ty)
                }
            }
            $( $(
                impl $nsub {
                    /// This nested type as a [`WellKnown`].
                    pub const fn to_well_known(self) -> WellKnown {
                        WellKnown::$nvariant(self)
                    }
                }
                impl ::core::convert::From<$nsub> for WellKnown {
                    fn from(ty: $nsub) -> Self {
                        WellKnown::$nvariant(ty)
                    }
                }
            )+ )?
        )+
    };
}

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
/// `#[registry(member_of = WellKnownMethod::Group)]`). This replaces the hand-written
/// `well_known_methods!` catalog macro — the sub-enums are now ordinary registries.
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

            /// The well-known method declared on `declaring` with the given `name`
            /// and parameter types — the method-level analogue of
            /// [`WellKnown::from_full_name`]. Among overloads the one whose
            /// parameters match wins; with none matching, the first declared.
            pub fn from_declaring_name_and_params(
                declaring: WellKnown,
                name: &str,
                params: &[crate::dotnet::signature::TypeSig],
            ) -> Option<WellKnownMethod> {
                $(
                    if declaring == $declaring.into() {
                        if let Some(m) = $sub::from_name_and_params(name, params) {
                            return Some(WellKnownMethod::$group(m));
                        }
                    }
                )+
                None
            }

            /// The first method of `declaring` named `name` (overloads collapse
            /// to the first declared; see [`Self::from_declaring_name_and_params`]).
            pub fn from_declaring_and_name(
                declaring: WellKnown,
                name: &str,
            ) -> Option<WellKnownMethod> {
                $(
                    if declaring == $declaring.into() {
                        if let Some(m) = $sub::from_name(name) {
                            return Some(WellKnownMethod::$group(m));
                        }
                    }
                )+
                None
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
