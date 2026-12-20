//! Common .NET types, assemblies and methods, named by enum instead of string.
//!
//! [`WellKnown`] (one variant per type registry, such as [`SystemType`], grouped
//! by [`WellKnownNamespace`]) names types; [`WellKnownModule`] names
//! assemblies; [`WellKnownMethod`] names methods along with their signatures.
//! Anything taking a [`TypeName`] accepts the type enums as well as strings.
//!
//! ```
//! use hao::prelude::*;
//! use hao::prelude::well_known::{ConsoleMethod, SystemType};
//!
//! let mut module = Module::new("Demo", ModuleKind::Dll, TargetRuntime::NetCore(9));
//! let object = module.corlib_type(SystemType::Object)?;
//! assert!(object.full_name_is(SystemType::Object));
//!
//! // Adds `System.Console` and a reference to `Console.WriteLine(string)`.
//! let _write_line = module.import_well_known_method(ConsoleMethod::WriteLineStr)?;
//! assert!(module.find_assembly_ref("System.Console").is_some());
//! # Ok::<(), hao::error::HaoError>(())
//! ```

use std::borrow::Cow;

use bitflags::bitflags;

#[macro_use]
mod macros;

mod field;
pub use field::*;

mod framework;

mod method;
pub use method::*;

mod runtime_methods;
mod value_methods;
pub use runtime_methods::*;
pub use value_methods::*;

/// Whether the signature type `sig` is the registry type `ty`: a class or value
/// type of that namespace and name, its generic arity (`` List`1 ``) ignored.
/// The derived `matches_params` of a method registry compares named parameter
/// types with it.
#[doc(hidden)]
pub fn sig_names_type(sig: &crate::dotnet::signature::TypeSig, ty: impl TypeName) -> bool {
    use crate::dotnet::signature::TypeSig;
    let (namespace, name) = ty.type_name();
    // Custom modifiers (`modopt(IsConst) string`) don't change the type named.
    let sig = sig.unmodified();
    // A primitive is encoded as its element type, not a named reference.
    if let TypeSig::Primitive(primitive) = sig {
        return namespace == "System"
            && (primitive.clr_name() == Some(&*name)
                || (*primitive == crate::dotnet::signature::PrimitiveType::Void
                    && name == "Void"));
    }
    let (TypeSig::Class(t) | TypeSig::ValueType(t)) = sig else {
        return false;
    };
    // A generic type's arity suffix (`Func`2`) is on both names, or neither.
    let without_arity = |name: &str| name.split('`').next().unwrap_or_default().to_owned();
    t.namespace() == *namespace && without_arity(&t.name()) == without_arity(&name)
}

/// `sig` with a named `System` primitive (`System.Int32`, `System.String`,
/// `System.TypedReference`, …) replaced by its primitive element type, as
/// signatures encode them. The method and field registry derives run a named
/// signature type through it.
#[doc(hidden)]
pub fn primitive_sig(sig: crate::dotnet::signature::TypeSig) -> crate::dotnet::signature::TypeSig {
    use crate::dotnet::signature::{PrimitiveType, TypeSig};
    let (TypeSig::Class(t) | TypeSig::ValueType(t)) = &sig else {
        return sig;
    };
    if t.namespace() != "System" {
        return sig;
    }
    let name = t.name();
    let primitive = if name == "Void" {
        Some(PrimitiveType::Void)
    } else {
        PrimitiveType::from_clr_name(&name).filter(|p| p.clr_name() == Some(name.as_str()))
    };
    primitive.map_or(sig, TypeSig::Primitive)
}

mod module;
pub use module::{AssemblyName, WellKnownModule};

#[doc(hidden)]
pub mod const_str;

mod registry;
pub use registry::{MethodRegistry, NamespaceRegistry, TypeRegistry};

mod namespaces;
pub use namespaces::{WellKnown, WellKnownNamespace};

mod types;
pub use types::*;

bitflags! {
    /// The values of `System.Reflection.BindingFlags`, for passing to
    /// reflection methods such as `Type.GetMethod(string, BindingFlags)`
    /// (emit with `ldc.i4` via [`bits`](Self::bits)).
    ///
    /// The *type reference* for signatures is separate:
    /// [`SystemReflectionType::BindingFlags`].
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct BindingFlags: i32 {
        /// No flags.
        const DEFAULT = 0;
        /// Match member names case-insensitively.
        const IGNORE_CASE = 1;
        /// Only members declared on the type itself, not inherited ones.
        const DECLARED_ONLY = 2;
        /// Include instance members.
        const INSTANCE = 4;
        /// Include static members.
        const STATIC = 8;
        /// Include public members.
        const PUBLIC = 16;
        /// Include non-public (private, internal, protected) members.
        const NON_PUBLIC = 32;
        /// Include public and protected static members of base types.
        const FLATTEN_HIERARCHY = 64;
        /// `InvokeMember`: invoke a method.
        const INVOKE_METHOD = 0x100;
        /// `InvokeMember`: call a constructor.
        const CREATE_INSTANCE = 0x200;
        /// `InvokeMember`: read a field.
        const GET_FIELD = 0x400;
        /// `InvokeMember`: write a field.
        const SET_FIELD = 0x800;
        /// `InvokeMember`: read a property.
        const GET_PROPERTY = 0x1000;
        /// `InvokeMember`: write a property.
        const SET_PROPERTY = 0x2000;
        /// COM: call a `PROPPUT` member.
        const PUT_DISP_PROPERTY = 0x4000;
        /// COM: call a `PROPPUTREF` member.
        const PUT_REF_DISP_PROPERTY = 0x8000;
        /// Argument types must match parameter types exactly, without conversions.
        const EXACT_BINDING = 0x1_0000;
        /// Not implemented by the runtime.
        const SUPPRESS_CHANGE_TYPE = 0x2_0000;
        /// Match methods whose parameter count fits once optional parameters are filled with defaults.
        const OPTIONAL_PARAM_BINDING = 0x4_0000;
        /// COM interop: ignore the member's return value.
        const IGNORE_RETURN = 0x100_0000;
    }
}

/// A type named either by a full-name string (`"System.Text.StringBuilder"`) or
/// by a compile-checked [`WellKnown`] value or one of its namespace sub-enums
/// ([`SystemType`], [`SystemRuntimeInteropServicesType`], ...).
///
/// This is what the by-name importers on [`Module`](crate::Module) accept —
/// [`import_type`](crate::Module::import_type),
/// [`import_type_from`](crate::Module::import_type_from),
/// [`corlib_type`](crate::Module::corlib_type),
/// [`import_corlib_method`](crate::Module::import_corlib_method) and friends — so
/// a magic string and a checked `SystemType::String` are interchangeable.
///
/// Implemented for a dotted `&str`/`String` (split on the last `.`), an explicit
/// `(namespace, name)` tuple, and the well-known enums.
///
/// ```
/// # use hao::dotnet::entries::well_known::{TypeName, SystemType};
/// assert_eq!(SystemType::String.type_name(), ("System".into(), "String".into()));
/// assert_eq!("System.Text.StringBuilder".type_name(), ("System.Text".into(), "StringBuilder".into()));
/// assert_eq!(("System", "Object").type_name(), ("System".into(), "Object".into()));
/// ```
pub trait TypeName {
    /// The `(namespace, type name)` pair. The well-known enum implementations
    /// strip any generic arity suffix (`` HashSet`1 `` → `HashSet`); the `&str`
    /// and tuple implementations pass the name through verbatim.
    fn type_name(&self) -> (Cow<'_, str>, Cow<'_, str>);

    /// Whether this names a value type (a struct/enum), so a signature uses
    /// `valuetype` and an instance call uses `call` (not `callvirt`). Defaults to
    /// `false`; a `#[derive(TypeRegistry)]` enum reports its `#[registry(value_type)]`
    /// variants, and a plain string/tuple name can't know, so it stays `false`.
    fn is_value_type(&self) -> bool {
        false
    }
}

/// Importing a *registry entry* — a type or a method — into a [`Module`](crate::Module), adding
/// the references it needs. Implemented by `#[derive(TypeRegistry)]` (binds a
/// [`TypeSig`](crate::dotnet::signature::TypeSig), `class`/`valuetype` chosen from
/// [`is_value_type`](TypeName::is_value_type)) and, later, `#[derive(MethodRegistry)]`
/// (binds a [`ManagedMethod`](crate::dotnet::il::ManagedMethod) with the call kind
/// from the catalog). Because the two produce different `Imported` types, a bare
/// `import { Path; }` in the IL macros names either a type or a method and the Rust
/// type picks the impl — no parse-time disambiguation.
pub trait RegistryImport {
    /// What the import binds: a `TypeSig` for a type, a `ManagedMethod` for a method.
    type Imported;

    /// Import this entry into `module`, returning the binding the body uses.
    fn import_into(self, module: &mut crate::Module) -> crate::error::Result<Self::Imported>;
}

impl TypeName for &str {
    fn type_name(&self) -> (Cow<'_, str>, Cow<'_, str>) {
        let (namespace, name) = self.rsplit_once('.').unwrap_or(("", self));
        (Cow::Borrowed(namespace), Cow::Borrowed(name))
    }
}

impl TypeName for String {
    fn type_name(&self) -> (Cow<'_, str>, Cow<'_, str>) {
        let (namespace, name) = self.rsplit_once('.').unwrap_or(("", self.as_str()));
        (Cow::Borrowed(namespace), Cow::Borrowed(name))
    }
}

/// An explicit `(namespace, name)` pair, e.g. `("System", "Object")`.
impl TypeName for (&str, &str) {
    fn type_name(&self) -> (Cow<'_, str>, Cow<'_, str>) {
        (Cow::Borrowed(self.0), Cow::Borrowed(self.1))
    }
}

// `impl TypeName for WellKnown` (with `is_value_type` delegation) is generated by
// `#[derive(NamespaceRegistry)]` on `WellKnownNamespace`.

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn types_know_their_assembly() {
        // Their namespace's assembly...
        assert_eq!(
            WellKnown::System(SystemType::Object).module(),
            WellKnownModule::SystemRuntime
        );
        // ...unless the table lists them as living elsewhere.
        assert_eq!(
            WellKnown::System(SystemType::Console).module(),
            WellKnownModule::SystemConsole
        );
        assert_eq!(
            WellKnown::SystemCollections(SystemCollectionsType::ArrayList).module(),
            WellKnownModule::SystemRuntime
        );
    }

    #[test]
    fn well_known_round_trips() {
        // Including the new namespaces and additions to existing sub-enums.
        for (namespace, name) in [
            ("System", "Console"),
            ("System", "ArgumentNullException"),
            ("System.Text", "StringBuilder"),
            (
                "System.Runtime.InteropServices",
                "UnmanagedCallersOnlyAttribute",
            ),
            ("System.Reflection", "BindingFlags"),
            ("System.Diagnostics", "Stopwatch"),
            ("System.IO", "Path"),
            ("System.Globalization", "CultureInfo"),
            ("System.Collections.Generic", "HashSet`1"),
            ("System", "AppDomain"),
            (
                "System.Runtime.CompilerServices",
                "CallConvSuppressGCTransition",
            ),
            ("System.Runtime.CompilerServices", "CallConvCdecl"),
        ] {
            let wk = WellKnown::from_full_name(namespace, name)
                .unwrap_or_else(|| panic!("{namespace}.{name} should be well known"));
            let stripped = name.split('`').next().unwrap();
            assert_eq!(wk.full_name(), (namespace, stripped));
            // The metadata name round-trips.
            assert_eq!(wk.metadata_full_name(), (namespace, name));
        }
    }

    #[test]
    fn type_name_impls() {
        assert_eq!(
            SystemType::String.type_name(),
            ("System".into(), "String".into())
        );
        assert_eq!(
            SystemIoType::Path.type_name(),
            ("System.IO".into(), "Path".into())
        );
        assert_eq!(
            SystemRuntimeInteropServicesType::GCHandle.type_name(),
            ("System.Runtime.InteropServices".into(), "GCHandle".into())
        );
        // References use the metadata name, arity included; `name()` strips it.
        assert_eq!(
            SystemCollectionsGenericType::HashSet_1.type_name(),
            ("System.Collections.Generic".into(), "HashSet`1".into())
        );
        assert_eq!(SystemCollectionsGenericType::HashSet_1.name(), "HashSet");
        // A free-form string splits on the last dot.
        assert_eq!(
            "System.Text.StringBuilder".type_name(),
            ("System.Text".into(), "StringBuilder".into())
        );
    }

    #[test]
    fn an_overload_told_apart_by_a_generic_parameter_type() {
        use crate::dotnet::signature::TypeSig;
        use crate::prelude::*;
        // `new List<int>(IEnumerable<int>)` and `new List<int>(int capacity)`
        // take one parameter each: the parameter's generic type decides.
        let mut module = Module::new("Test", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let token = module
            .import_well_known_method_generic(ListTMethod::NewFrom, &[TypeSig::INT32], &[])
            .unwrap();
        assert_eq!(token.well_known_method(), Some(ListTMethod::NewFrom.into()));
    }
}
