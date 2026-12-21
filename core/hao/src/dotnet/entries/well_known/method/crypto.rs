//! `System.Security.Cryptography`: the hash algorithms and `RSA`.

use super::super::SystemSecurityCryptographyType;
use super::WellKnownMethod;
use crate::MethodRegistry;

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemSecurityCryptographyType::SHA256, member_of = WellKnownMethod::Sha256)]
pub enum Sha256Method {
    #[sig(static "HashData" ([u8]) -> [u8])]
    HashData,
    #[sig(static "Create" () -> { SystemSecurityCryptographyType::SHA256 })]
    Create,
    #[sig(instance "ComputeHash" ([u8]) -> [u8])]
    ComputeHash,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemSecurityCryptographyType::SHA1, member_of = WellKnownMethod::Sha1)]
pub enum Sha1Method {
    #[sig(static "HashData" ([u8]) -> [u8])]
    HashData,
    #[sig(static "Create" () -> { SystemSecurityCryptographyType::SHA1 })]
    Create,
    #[sig(instance "ComputeHash" ([u8]) -> [u8])]
    ComputeHash,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemSecurityCryptographyType::MD5, member_of = WellKnownMethod::Md5)]
pub enum Md5Method {
    #[sig(static "HashData" ([u8]) -> [u8])]
    HashData,
    #[sig(static "Create" () -> { SystemSecurityCryptographyType::MD5 })]
    Create,
    #[sig(instance "ComputeHash" ([u8]) -> [u8])]
    ComputeHash,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemSecurityCryptographyType::HashAlgorithm, member_of = WellKnownMethod::HashAlgorithm)]
pub enum HashAlgorithmMethod {
    #[sig(instance "ComputeHash" ([u8]) -> [u8])]
    ComputeHash,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemSecurityCryptographyType::HashAlgorithmName, member_of = WellKnownMethod::HashAlgorithmName)]
pub enum HashAlgorithmNameMethod {
    #[sig(static "get_SHA256" () -> { SystemSecurityCryptographyType::HashAlgorithmName })]
    GetSha256,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemSecurityCryptographyType::RSASignaturePadding, member_of = WellKnownMethod::RsaSignaturePadding)]
pub enum RsaSignaturePaddingMethod {
    #[sig(static "get_Pkcs1" () -> { SystemSecurityCryptographyType::RSASignaturePadding })]
    GetPkcs1,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemSecurityCryptographyType::RSA, member_of = WellKnownMethod::Rsa)]
pub enum RsaMethod {
    #[sig(static "Create" () -> { SystemSecurityCryptographyType::RSA })]
    Create,
    #[sig(instance "FromXmlString" (string) -> void)]
    FromXmlString,
    #[sig(instance "VerifyHash" ([u8], [u8], { SystemSecurityCryptographyType::HashAlgorithmName }, { SystemSecurityCryptographyType::RSASignaturePadding }) -> bool)]
    VerifyHash,
}
