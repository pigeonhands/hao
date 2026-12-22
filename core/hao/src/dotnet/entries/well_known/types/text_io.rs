//! Text, data and I/O: `System.Text` (with `StringBuilder`'s nested types),
//! `System.Globalization`, `System.Numerics`, `System.IO`,
//! `System.IO.Compression` and `System.Xml.Linq`.

use super::super::{WellKnown, WellKnownNamespace};
use crate::TypeRegistry;

/// Well-known types in the `System.Xml.Linq` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = WellKnownNamespace::SystemXmlLinq, module = SystemXmlLinq)]
pub enum SystemXmlLinqType {
    Extensions,
    XAttribute,
    XCData,
    XComment,
    XContainer,
    XDeclaration,
    XDocument,
    XElement,
    XName,
    XNamespace,
    XObject,
    XProcessingInstruction,
}

/// Well-known types in the `System.Numerics` namespace. Each variant is the .NET
/// type name.
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = WellKnownNamespace::SystemNumerics, module = SystemRuntime)]
pub enum SystemNumericsType {
    BitOperations,
}

/// Well-known types in the `System.Text` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = WellKnownNamespace::SystemText, module = SystemRuntime)]
pub enum SystemTextType {
    Encoding,
    StringBuilder,
    #[registry(value_type)]
    Rune,
    #[registry(module = SystemTextEncodingExtensions)]
    UTF8Encoding,
    #[registry(module = SystemTextEncodingExtensions)]
    UnicodeEncoding,
    #[registry(module = SystemTextEncodingExtensions)]
    ASCIIEncoding,
    #[registry(value_type)]
    NormalizationForm,
}

/// Well-known types nested inside `System.Text.StringBuilder`. A nested type's
/// metadata namespace is empty; its enclosing type is given per-variant by
/// `#[registry(nested_in = ..)]` (a cross-enum path to the enclosing type).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = WellKnownNamespace::SystemText, member_of = WellKnown, module = SystemRuntime)]
pub enum StringBuilderNestedType {
    #[registry(nested_in = SystemTextType::StringBuilder)]
    #[registry(value_type)]
    AppendInterpolatedStringHandler,
}

/// Well-known types in the `System.IO` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = WellKnownNamespace::SystemIo, module = SystemRuntime)]
pub enum SystemIoType {
    Path,
    File,
    Directory,
    FileInfo,
    DirectoryInfo,
    Stream,
    MemoryStream,
    FileStream,
    StreamReader,
    StreamWriter,
    BinaryReader,
    BinaryWriter,
    TextReader,
    TextWriter,
    #[registry(value_type)]
    FileMode,
    #[registry(value_type)]
    FileAccess,
    #[registry(value_type)]
    FileShare,
    #[registry(value_type)]
    SeekOrigin,
    IOException,
    FileNotFoundException,
    DirectoryNotFoundException,
    InvalidDataException,
}

/// Well-known types in the `System.IO.Compression` namespace.
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = WellKnownNamespace::SystemIoCompression, module = SystemIoCompression)]
pub enum SystemIoCompressionType {
    DeflateStream,
    GZipStream,
    /// `CompressionMode` is an `enum` (a value type): `Decompress = 0`, `Compress = 1`.
    #[registry(value_type)]
    CompressionMode,
    /// `CompressionLevel` is an `enum` (a value type), used by the write-side ctors.
    #[registry(value_type)]
    CompressionLevel,
}

/// Well-known types in the `System.Globalization` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = WellKnownNamespace::SystemGlobalization, module = SystemRuntime)]
pub enum SystemGlobalizationType {
    CultureInfo,
    #[registry(value_type)]
    NumberStyles,
    #[registry(value_type)]
    DateTimeStyles,
    NumberFormatInfo,
    DateTimeFormatInfo,
    CompareInfo,
    RegionInfo,
    TextInfo,
    Calendar,
}
