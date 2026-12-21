//! `System.Security`, `System.Security.Permissions` and
//! `System.Security.Cryptography`.

use super::super::WellKnownNamespace;
use crate::TypeRegistry;

/// Well-known types in the `System.Security` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = WellKnownNamespace::SystemSecurity, module = SystemRuntime)]
pub enum SystemSecurityType {
    UnverifiableCodeAttribute,
}

/// Well-known types in the `System.Security.Permissions` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = WellKnownNamespace::SystemSecurityPermissions, module = SystemRuntime)]
pub enum SystemSecurityPermissionsType {
    #[registry(value_type)]
    SecurityAction,
    SecurityAttribute,
    SecurityPermissionAttribute,
    PermissionSetAttribute,
}

/// Well-known types in the `System.Security.Cryptography` namespace.
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = WellKnownNamespace::SystemSecurityCryptography, module = SystemSecurityCryptography)]
pub enum SystemSecurityCryptographyType {
    RSA,
    SHA256,
    SHA1,
    MD5,
    /// The abstract base of every hash algorithm; `ComputeHash` is declared here
    /// and inherited by `SHA256`/`SHA1`/`MD5`.
    HashAlgorithm,
    /// `HashAlgorithmName` is a `readonly struct`, so it must emit as `valuetype`;
    /// otherwise `get_SHA256`'s return type (and `RSA.VerifyHash`'s parameter) carry
    /// `class` and the member refs fail to bind at runtime (`MissingMethodException`).
    #[registry(value_type)]
    HashAlgorithmName,
    RSASignaturePadding,
}
