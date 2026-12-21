//! Streams and files: `Stream`, `MemoryStream`, `StreamReader`, `File` and the
//! `DeflateStream`/`GZipStream` compressors.

use super::super::{SystemIoCompressionType, SystemIoType};
use super::WellKnownMethod;
use crate::MethodRegistry;

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemIoType::Stream, member_of = WellKnownMethod::Stream)]
pub enum StreamMethod {
    #[sig(instance "get_Length" () -> i64)]
    GetLength,
    #[sig(instance "ReadByte" () -> i32)]
    ReadByte,
    #[sig(instance "Read" ([u8], i32, i32) -> i32)]
    Read,
    #[sig(instance "Write" ([u8], i32, i32) -> void)]
    Write,
    #[sig(instance "CopyTo" ({ SystemIoType::Stream }) -> void)]
    CopyTo,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemIoType::MemoryStream, member_of = WellKnownMethod::MemoryStream)]
pub enum MemoryStreamMethod {
    #[sig(ctor ".ctor" () -> void)]
    New,
    #[sig(ctor ".ctor" ([u8]) -> void)]
    NewBytes,
    #[sig(ctor ".ctor" ([u8], bool) -> void)]
    NewFromArrayWritable,
    #[sig(instance "ToArray" () -> [u8])]
    ToArray,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemIoCompressionType::DeflateStream, member_of = WellKnownMethod::DeflateStream)]
pub enum DeflateStreamMethod {
    #[sig(ctor ".ctor" ({ SystemIoType::Stream }, { SystemIoCompressionType::CompressionMode }) -> void)]
    New,
    #[sig(ctor ".ctor" ({ SystemIoType::Stream }, { SystemIoCompressionType::CompressionMode }, bool) -> void)]
    NewLeaveOpen,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemIoCompressionType::GZipStream, member_of = WellKnownMethod::GZipStream)]
pub enum GZipStreamMethod {
    #[sig(ctor ".ctor" ({ SystemIoType::Stream }, { SystemIoCompressionType::CompressionMode }) -> void)]
    New,
    #[sig(ctor ".ctor" ({ SystemIoType::Stream }, { SystemIoCompressionType::CompressionMode }, bool) -> void)]
    NewLeaveOpen,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemIoType::StreamReader, member_of = WellKnownMethod::StreamReader)]
pub enum StreamReaderMethod {
    #[sig(ctor ".ctor" ({ SystemIoType::Stream }) -> void)]
    NewStream,
    #[sig(instance "ReadToEnd" () -> string)]
    ReadToEnd,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemIoType::File, member_of = WellKnownMethod::File)]
pub enum FileMethod {
    #[sig(static "ReadAllBytes" (string) -> [u8])]
    ReadAllBytes,
    #[sig(static "ReadAllText" (string) -> string)]
    ReadAllText,
}
