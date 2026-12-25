//! Memory, the GC and native interop: `GC`, `GCHandle`, `Marshal`, `RuntimeInformation`,
//! `OSPlatform`, `RuntimeHelpers` and `Buffer`.

use super::super::{
    SystemRuntimeCompilerServicesType, SystemRuntimeInteropServicesType, SystemType,
};
use super::WellKnownMethod;
use crate::MethodRegistry;

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemType::GC, member_of = WellKnownMethod::Gc)]
pub enum GcMethod {
    #[sig(static "Collect" () -> void)]
    Collect,
    #[sig(static "Collect" (i32) -> void)]
    CollectGen,
    #[sig(static "SuppressFinalize" (object) -> void)]
    SuppressFinalize,
    #[sig(static "TryStartNoGCRegion" (i64) -> bool)]
    TryStartNoGCRegion,
    #[sig(static "EndNoGCRegion" () -> void)]
    EndNoGCRegion,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemRuntimeInteropServicesType::GCHandle, member_of = WellKnownMethod::GcHandle)]
pub enum GcHandleMethod {
    /// A normal (strong) handle.
    #[sig(static "Alloc" (object) -> { SystemRuntimeInteropServicesType::GCHandle })]
    Alloc,
    /// A handle of the given `GCHandleType`.
    #[sig(static "Alloc" (object, { SystemRuntimeInteropServicesType::GCHandleType }) -> { SystemRuntimeInteropServicesType::GCHandle })]
    AllocOfType,
    #[sig(static "ToIntPtr" ({ SystemRuntimeInteropServicesType::GCHandle }) -> nint)]
    ToIntPtr,
    #[sig(static "FromIntPtr" (nint) -> { SystemRuntimeInteropServicesType::GCHandle })]
    FromIntPtr,
    #[sig(instance "get_Target" () -> object)]
    GetTarget,
    #[sig(instance "Free" () -> void)]
    Free,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemRuntimeInteropServicesType::Marshal, member_of = WellKnownMethod::Marshal)]
pub enum MarshalMethod {
    #[sig(static "PtrToStringAuto" (nint) -> string)]
    PtrToStringAuto,
    #[sig(static "StringToCoTaskMemUni" (string) -> nint)]
    StringToCoTaskMemUni,
    #[sig(static "AllocCoTaskMem" (i32) -> nint)]
    AllocCoTaskMem,
    #[sig(static "FreeCoTaskMem" (nint) -> void)]
    FreeCoTaskMem,
    #[sig(static "UnsafeAddrOfPinnedArrayElement" ({ SystemType::Array }, i32) -> nint)]
    UnsafeAddrOfPinnedArrayElement,
    #[sig(static "ReadInt32" (nint, i32) -> i32)]
    ReadInt32,
    #[sig(static "WriteInt32" (nint, i32, i32) -> void)]
    WriteInt32,
    #[sig(static "WriteIntPtr" (nint, i32, nint) -> void)]
    WriteIntPtr,
    /// The unmanaged size of a non-generic type.
    #[sig(static "SizeOf" ({ SystemType::Type }) -> i32)]
    SizeOfType,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemRuntimeInteropServicesType::RuntimeInformation,
           member_of = WellKnownMethod::RuntimeInformation)]
pub enum RuntimeInformationMethod {
    #[sig(static "IsOSPlatform" ({ SystemRuntimeInteropServicesType::OSPlatform }) -> bool)]
    IsOSPlatform,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemRuntimeInteropServicesType::OSPlatform,
           member_of = WellKnownMethod::OSPlatform)]
pub enum OSPlatformMethod {
    #[sig(static "get_Windows" () -> { SystemRuntimeInteropServicesType::OSPlatform })]
    GetWindows,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemRuntimeCompilerServicesType::RuntimeHelpers, member_of = WellKnownMethod::RuntimeHelpers)]
pub enum RuntimeHelpersMethod {
    #[sig(static "PrepareMethod" ({ SystemType::RuntimeMethodHandle }) -> void)]
    PrepareMethod,
    #[sig(static "InitializeArray" ({ SystemType::Array }, { SystemType::RuntimeFieldHandle }) -> void)]
    InitializeArray,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemType::Buffer, member_of = WellKnownMethod::Buffer)]
pub enum BufferMethod {
    #[sig(static "ByteLength" ({ SystemType::Array }) -> i32)]
    ByteLength,
    #[sig(static "GetByte" ({ SystemType::Array }, i32) -> u8)]
    GetByte,
    #[sig(static "SetByte" ({ SystemType::Array }, i32, u8) -> void)]
    SetByte,
    #[sig(static "BlockCopy" ({ SystemType::Array }, i32, { SystemType::Array }, i32, i32) -> void)]
    BlockCopy,
}
