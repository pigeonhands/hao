//! `System.Convert`: conversions between the primitive types, strings and
//! base-64.

use super::super::SystemType;
use super::WellKnownMethod;
use crate::MethodRegistry;

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemType::Convert, member_of = WellKnownMethod::Convert)]
pub enum ConvertMethod {
    #[sig(static "ToString" (object) -> string)]
    ToStringObj,
    #[sig(static "ToInt32" (string) -> i32)]
    ToInt32Str,
    #[sig(static "ToInt64" (string) -> i64)]
    ToInt64Str,
    #[sig(static "ToBoolean" (string) -> bool)]
    ToBooleanStr,
    #[sig(static "FromBase64String" (string) -> [u8])]
    FromBase64String,
    #[sig(static "ToBase64String" ([u8]) -> string)]
    ToBase64String,
    #[sig(static "ToString" (i32) -> string)]
    ToStringI32,
    #[sig(static "ToString" (i32, i32) -> string)]
    ToStringBase,
    #[sig(static "ToInt32" (f64) -> i32)]
    ToInt32F64,
    #[sig(static "ToInt32" (i64) -> i32)]
    ToInt32I64,
    #[sig(static "ToInt32" (string, i32) -> i32)]
    ToInt32Base,
    #[sig(static "ToInt64" (string, i32) -> i64)]
    ToInt64Base,
    #[sig(static "ToInt32" (object) -> i32)]
    ToInt32Obj,
    #[sig(static "ToInt64" (object) -> i64)]
    ToInt64Obj,
    #[sig(static "ToByte" (string) -> u8)]
    ToByteStr,
    #[sig(static "ToByte" (i32) -> u8)]
    ToByteI32,
    #[sig(static "ToSByte" (string) -> i8)]
    ToSByteStr,
    #[sig(static "ToInt16" (string) -> i16)]
    ToInt16Str,
    #[sig(static "ToUInt16" (string) -> u16)]
    ToUInt16Str,
    #[sig(static "ToUInt32" (string) -> u32)]
    ToUInt32Str,
    #[sig(static "ToUInt64" (string) -> u64)]
    ToUInt64Str,
    #[sig(static "ToChar" (i32) -> char)]
    ToCharI32,
    #[sig(static "ToDouble" (i32) -> f64)]
    ToDoubleI32,
    #[sig(static "ToSingle" (f64) -> f32)]
    ToSingleF64,
    #[sig(static "ToSingle" (i32) -> f32)]
    ToSingleI32,
    #[sig(static "ToSingle" (object) -> f32)]
    ToSingleObj,
    #[sig(static "ToSingle" (string) -> f32)]
    ToSingleStr,
    #[sig(static "ToBase64String" ([u8], i32, i32) -> string)]
    ToBase64StringRange,
    #[sig(static "FromBase64CharArray" ([char], i32, i32) -> [u8])]
    FromBase64CharArray,
    #[sig(static "ToBoolean" (bool) -> bool)]
    ToBooleanBool,
    #[sig(static "ToBoolean" (u8) -> bool)]
    ToBooleanU8,
    #[sig(static "ToBoolean" (char) -> bool)]
    ToBooleanChar,
    #[sig(static "ToBoolean" (f64) -> bool)]
    ToBooleanF64,
    #[sig(static "ToBoolean" (i16) -> bool)]
    ToBooleanI16,
    #[sig(static "ToBoolean" (i32) -> bool)]
    ToBooleanI32,
    #[sig(static "ToBoolean" (i64) -> bool)]
    ToBooleanI64,
    #[sig(static "ToBoolean" (object) -> bool)]
    ToBooleanObj,
    #[sig(static "ToBoolean" (object, { SystemType::IFormatProvider }) -> bool)]
    ToBooleanObjProvider,
    #[sig(static "ToBoolean" (i8) -> bool)]
    ToBooleanI8,
    #[sig(static "ToBoolean" (f32) -> bool)]
    ToBooleanF32,
    #[sig(static "ToBoolean" (string, { SystemType::IFormatProvider }) -> bool)]
    ToBooleanStrProvider,
    #[sig(static "ToBoolean" (u16) -> bool)]
    ToBooleanU16,
    #[sig(static "ToBoolean" (u32) -> bool)]
    ToBooleanU32,
    #[sig(static "ToBoolean" (u64) -> bool)]
    ToBooleanU64,
    #[sig(static "ToByte" (bool) -> u8)]
    ToByteBool,
    #[sig(static "ToByte" (u8) -> u8)]
    ToByteU8,
    #[sig(static "ToByte" (char) -> u8)]
    ToByteChar,
    #[sig(static "ToByte" (f64) -> u8)]
    ToByteF64,
    #[sig(static "ToByte" (i16) -> u8)]
    ToByteI16,
    #[sig(static "ToByte" (i64) -> u8)]
    ToByteI64,
    #[sig(static "ToByte" (object) -> u8)]
    ToByteObj,
    #[sig(static "ToByte" (object, { SystemType::IFormatProvider }) -> u8)]
    ToByteObjProvider,
    #[sig(static "ToByte" (i8) -> u8)]
    ToByteI8,
    #[sig(static "ToByte" (f32) -> u8)]
    ToByteF32,
    #[sig(static "ToByte" (string, { SystemType::IFormatProvider }) -> u8)]
    ToByteStrProvider,
    #[sig(static "ToByte" (string, i32) -> u8)]
    ToByteStrBase,
    #[sig(static "ToByte" (u16) -> u8)]
    ToByteU16,
    #[sig(static "ToByte" (u32) -> u8)]
    ToByteU32,
    #[sig(static "ToByte" (u64) -> u8)]
    ToByteU64,
    #[sig(static "ToChar" (bool) -> char)]
    ToCharBool,
    #[sig(static "ToChar" (u8) -> char)]
    ToCharU8,
    #[sig(static "ToChar" (char) -> char)]
    ToCharChar,
    #[sig(static "ToChar" (f64) -> char)]
    ToCharF64,
    #[sig(static "ToChar" (i16) -> char)]
    ToCharI16,
    #[sig(static "ToChar" (i64) -> char)]
    ToCharI64,
    #[sig(static "ToChar" (object) -> char)]
    ToCharObj,
    #[sig(static "ToChar" (object, { SystemType::IFormatProvider }) -> char)]
    ToCharObjProvider,
    #[sig(static "ToChar" (i8) -> char)]
    ToCharI8,
    #[sig(static "ToChar" (f32) -> char)]
    ToCharF32,
    #[sig(static "ToChar" (string) -> char)]
    ToCharStr,
    #[sig(static "ToChar" (string, { SystemType::IFormatProvider }) -> char)]
    ToCharStrProvider,
    #[sig(static "ToChar" (u16) -> char)]
    ToCharU16,
    #[sig(static "ToChar" (u32) -> char)]
    ToCharU32,
    #[sig(static "ToChar" (u64) -> char)]
    ToCharU64,
    #[sig(static "ToDouble" (bool) -> f64)]
    ToDoubleBool,
    #[sig(static "ToDouble" (u8) -> f64)]
    ToDoubleU8,
    #[sig(static "ToDouble" (char) -> f64)]
    ToDoubleChar,
    #[sig(static "ToDouble" (f64) -> f64)]
    ToDoubleF64,
    #[sig(static "ToDouble" (i16) -> f64)]
    ToDoubleI16,
    #[sig(static "ToDouble" (i64) -> f64)]
    ToDoubleI64,
    #[sig(static "ToDouble" (object) -> f64)]
    ToDoubleObj,
    #[sig(static "ToDouble" (object, { SystemType::IFormatProvider }) -> f64)]
    ToDoubleObjProvider,
    #[sig(static "ToDouble" (i8) -> f64)]
    ToDoubleI8,
    #[sig(static "ToDouble" (f32) -> f64)]
    ToDoubleF32,
    #[sig(static "ToDouble" (string) -> f64)]
    ToDoubleStr,
    #[sig(static "ToDouble" (string, { SystemType::IFormatProvider }) -> f64)]
    ToDoubleStrProvider,
    #[sig(static "ToDouble" (u16) -> f64)]
    ToDoubleU16,
    #[sig(static "ToDouble" (u32) -> f64)]
    ToDoubleU32,
    #[sig(static "ToDouble" (u64) -> f64)]
    ToDoubleU64,
    #[sig(static "ToInt16" (bool) -> i16)]
    ToInt16Bool,
    #[sig(static "ToInt16" (u8) -> i16)]
    ToInt16U8,
    #[sig(static "ToInt16" (char) -> i16)]
    ToInt16Char,
    #[sig(static "ToInt16" (f64) -> i16)]
    ToInt16F64,
    #[sig(static "ToInt16" (i16) -> i16)]
    ToInt16I16,
    #[sig(static "ToInt16" (i32) -> i16)]
    ToInt16I32,
    #[sig(static "ToInt16" (i64) -> i16)]
    ToInt16I64,
    #[sig(static "ToInt16" (object) -> i16)]
    ToInt16Obj,
    #[sig(static "ToInt16" (object, { SystemType::IFormatProvider }) -> i16)]
    ToInt16ObjProvider,
    #[sig(static "ToInt16" (i8) -> i16)]
    ToInt16I8,
    #[sig(static "ToInt16" (f32) -> i16)]
    ToInt16F32,
    #[sig(static "ToInt16" (string, { SystemType::IFormatProvider }) -> i16)]
    ToInt16StrProvider,
    #[sig(static "ToInt16" (string, i32) -> i16)]
    ToInt16StrBase,
    #[sig(static "ToInt16" (u16) -> i16)]
    ToInt16U16,
    #[sig(static "ToInt16" (u32) -> i16)]
    ToInt16U32,
    #[sig(static "ToInt16" (u64) -> i16)]
    ToInt16U64,
    #[sig(static "ToInt32" (bool) -> i32)]
    ToInt32Bool,
    #[sig(static "ToInt32" (u8) -> i32)]
    ToInt32U8,
    #[sig(static "ToInt32" (char) -> i32)]
    ToInt32Char,
    #[sig(static "ToInt32" (i16) -> i32)]
    ToInt32I16,
    #[sig(static "ToInt32" (i32) -> i32)]
    ToInt32I32,
    #[sig(static "ToInt32" (object, { SystemType::IFormatProvider }) -> i32)]
    ToInt32ObjProvider,
    #[sig(static "ToInt32" (i8) -> i32)]
    ToInt32I8,
    #[sig(static "ToInt32" (f32) -> i32)]
    ToInt32F32,
    #[sig(static "ToInt32" (string, { SystemType::IFormatProvider }) -> i32)]
    ToInt32StrProvider,
    #[sig(static "ToInt32" (u16) -> i32)]
    ToInt32U16,
    #[sig(static "ToInt32" (u32) -> i32)]
    ToInt32U32,
    #[sig(static "ToInt32" (u64) -> i32)]
    ToInt32U64,
    #[sig(static "ToInt64" (bool) -> i64)]
    ToInt64Bool,
    #[sig(static "ToInt64" (u8) -> i64)]
    ToInt64U8,
    #[sig(static "ToInt64" (char) -> i64)]
    ToInt64Char,
    #[sig(static "ToInt64" (f64) -> i64)]
    ToInt64F64,
    #[sig(static "ToInt64" (i16) -> i64)]
    ToInt64I16,
    #[sig(static "ToInt64" (i32) -> i64)]
    ToInt64I32,
    #[sig(static "ToInt64" (i64) -> i64)]
    ToInt64I64,
    #[sig(static "ToInt64" (object, { SystemType::IFormatProvider }) -> i64)]
    ToInt64ObjProvider,
    #[sig(static "ToInt64" (i8) -> i64)]
    ToInt64I8,
    #[sig(static "ToInt64" (f32) -> i64)]
    ToInt64F32,
    #[sig(static "ToInt64" (string, { SystemType::IFormatProvider }) -> i64)]
    ToInt64StrProvider,
    #[sig(static "ToInt64" (u16) -> i64)]
    ToInt64U16,
    #[sig(static "ToInt64" (u32) -> i64)]
    ToInt64U32,
    #[sig(static "ToInt64" (u64) -> i64)]
    ToInt64U64,
    #[sig(static "ToSByte" (bool) -> i8)]
    ToSByteBool,
    #[sig(static "ToSByte" (u8) -> i8)]
    ToSByteU8,
    #[sig(static "ToSByte" (char) -> i8)]
    ToSByteChar,
    #[sig(static "ToSByte" (f64) -> i8)]
    ToSByteF64,
    #[sig(static "ToSByte" (i16) -> i8)]
    ToSByteI16,
    #[sig(static "ToSByte" (i32) -> i8)]
    ToSByteI32,
    #[sig(static "ToSByte" (i64) -> i8)]
    ToSByteI64,
    #[sig(static "ToSByte" (object) -> i8)]
    ToSByteObj,
    #[sig(static "ToSByte" (object, { SystemType::IFormatProvider }) -> i8)]
    ToSByteObjProvider,
    #[sig(static "ToSByte" (i8) -> i8)]
    ToSByteI8,
    #[sig(static "ToSByte" (f32) -> i8)]
    ToSByteF32,
    #[sig(static "ToSByte" (string, { SystemType::IFormatProvider }) -> i8)]
    ToSByteStrProvider,
    #[sig(static "ToSByte" (string, i32) -> i8)]
    ToSByteStrBase,
    #[sig(static "ToSByte" (u16) -> i8)]
    ToSByteU16,
    #[sig(static "ToSByte" (u32) -> i8)]
    ToSByteU32,
    #[sig(static "ToSByte" (u64) -> i8)]
    ToSByteU64,
    #[sig(static "ToString" (bool) -> string)]
    ToStringBool,
    #[sig(static "ToString" (bool, { SystemType::IFormatProvider }) -> string)]
    ToStringBoolProvider,
    #[sig(static "ToString" (u8) -> string)]
    ToStringU8,
    #[sig(static "ToString" (u8, { SystemType::IFormatProvider }) -> string)]
    ToStringU8Provider,
    #[sig(static "ToString" (u8, i32) -> string)]
    ToStringU8Base,
    #[sig(static "ToString" (char) -> string)]
    ToStringChar,
    #[sig(static "ToString" (char, { SystemType::IFormatProvider }) -> string)]
    ToStringCharProvider,
    #[sig(static "ToString" (f64) -> string)]
    ToStringF64,
    #[sig(static "ToString" (f64, { SystemType::IFormatProvider }) -> string)]
    ToStringF64Provider,
    #[sig(static "ToString" (i16) -> string)]
    ToStringI16,
    #[sig(static "ToString" (i16, { SystemType::IFormatProvider }) -> string)]
    ToStringI16Provider,
    #[sig(static "ToString" (i16, i32) -> string)]
    ToStringI16Base,
    #[sig(static "ToString" (i32, { SystemType::IFormatProvider }) -> string)]
    ToStringI32Provider,
    #[sig(static "ToString" (i64) -> string)]
    ToStringI64,
    #[sig(static "ToString" (i64, { SystemType::IFormatProvider }) -> string)]
    ToStringI64Provider,
    #[sig(static "ToString" (i64, i32) -> string)]
    ToStringI64Base,
    #[sig(static "ToString" (object, { SystemType::IFormatProvider }) -> string)]
    ToStringObjProvider,
    #[sig(static "ToString" (i8) -> string)]
    ToStringI8,
    #[sig(static "ToString" (i8, { SystemType::IFormatProvider }) -> string)]
    ToStringI8Provider,
    #[sig(static "ToString" (f32) -> string)]
    ToStringF32,
    #[sig(static "ToString" (f32, { SystemType::IFormatProvider }) -> string)]
    ToStringF32Provider,
    #[sig(static "ToString" (string) -> string)]
    ToStringStr,
    #[sig(static "ToString" (string, { SystemType::IFormatProvider }) -> string)]
    ToStringStrProvider,
    #[sig(static "ToString" (u16) -> string)]
    ToStringU16,
    #[sig(static "ToString" (u16, { SystemType::IFormatProvider }) -> string)]
    ToStringU16Provider,
    #[sig(static "ToString" (u32) -> string)]
    ToStringU32,
    #[sig(static "ToString" (u32, { SystemType::IFormatProvider }) -> string)]
    ToStringU32Provider,
    #[sig(static "ToString" (u64) -> string)]
    ToStringU64,
    #[sig(static "ToString" (u64, { SystemType::IFormatProvider }) -> string)]
    ToStringU64Provider,
    #[sig(static "ToUInt16" (bool) -> u16)]
    ToUInt16Bool,
    #[sig(static "ToUInt16" (u8) -> u16)]
    ToUInt16U8,
    #[sig(static "ToUInt16" (char) -> u16)]
    ToUInt16Char,
    #[sig(static "ToUInt16" (f64) -> u16)]
    ToUInt16F64,
    #[sig(static "ToUInt16" (i16) -> u16)]
    ToUInt16I16,
    #[sig(static "ToUInt16" (i32) -> u16)]
    ToUInt16I32,
    #[sig(static "ToUInt16" (i64) -> u16)]
    ToUInt16I64,
    #[sig(static "ToUInt16" (object) -> u16)]
    ToUInt16Obj,
    #[sig(static "ToUInt16" (object, { SystemType::IFormatProvider }) -> u16)]
    ToUInt16ObjProvider,
    #[sig(static "ToUInt16" (i8) -> u16)]
    ToUInt16I8,
    #[sig(static "ToUInt16" (f32) -> u16)]
    ToUInt16F32,
    #[sig(static "ToUInt16" (string, { SystemType::IFormatProvider }) -> u16)]
    ToUInt16StrProvider,
    #[sig(static "ToUInt16" (string, i32) -> u16)]
    ToUInt16StrBase,
    #[sig(static "ToUInt16" (u16) -> u16)]
    ToUInt16U16,
    #[sig(static "ToUInt16" (u32) -> u16)]
    ToUInt16U32,
    #[sig(static "ToUInt16" (u64) -> u16)]
    ToUInt16U64,
    #[sig(static "ToUInt32" (bool) -> u32)]
    ToUInt32Bool,
    #[sig(static "ToUInt32" (u8) -> u32)]
    ToUInt32U8,
    #[sig(static "ToUInt32" (char) -> u32)]
    ToUInt32Char,
    #[sig(static "ToUInt32" (f64) -> u32)]
    ToUInt32F64,
    #[sig(static "ToUInt32" (i16) -> u32)]
    ToUInt32I16,
    #[sig(static "ToUInt32" (i32) -> u32)]
    ToUInt32I32,
    #[sig(static "ToUInt32" (i64) -> u32)]
    ToUInt32I64,
    #[sig(static "ToUInt32" (object) -> u32)]
    ToUInt32Obj,
    #[sig(static "ToUInt32" (object, { SystemType::IFormatProvider }) -> u32)]
    ToUInt32ObjProvider,
    #[sig(static "ToUInt32" (i8) -> u32)]
    ToUInt32I8,
    #[sig(static "ToUInt32" (f32) -> u32)]
    ToUInt32F32,
    #[sig(static "ToUInt32" (string, { SystemType::IFormatProvider }) -> u32)]
    ToUInt32StrProvider,
    #[sig(static "ToUInt32" (string, i32) -> u32)]
    ToUInt32StrBase,
    #[sig(static "ToUInt32" (u16) -> u32)]
    ToUInt32U16,
    #[sig(static "ToUInt32" (u32) -> u32)]
    ToUInt32U32,
    #[sig(static "ToUInt32" (u64) -> u32)]
    ToUInt32U64,
    #[sig(static "ToUInt64" (bool) -> u64)]
    ToUInt64Bool,
    #[sig(static "ToUInt64" (u8) -> u64)]
    ToUInt64U8,
    #[sig(static "ToUInt64" (char) -> u64)]
    ToUInt64Char,
    #[sig(static "ToUInt64" (f64) -> u64)]
    ToUInt64F64,
    #[sig(static "ToUInt64" (i16) -> u64)]
    ToUInt64I16,
    #[sig(static "ToUInt64" (i32) -> u64)]
    ToUInt64I32,
    #[sig(static "ToUInt64" (i64) -> u64)]
    ToUInt64I64,
    #[sig(static "ToUInt64" (object) -> u64)]
    ToUInt64Obj,
    #[sig(static "ToUInt64" (object, { SystemType::IFormatProvider }) -> u64)]
    ToUInt64ObjProvider,
    #[sig(static "ToUInt64" (i8) -> u64)]
    ToUInt64I8,
    #[sig(static "ToUInt64" (f32) -> u64)]
    ToUInt64F32,
    #[sig(static "ToUInt64" (string, { SystemType::IFormatProvider }) -> u64)]
    ToUInt64StrProvider,
    #[sig(static "ToUInt64" (string, i32) -> u64)]
    ToUInt64StrBase,
    #[sig(static "ToUInt64" (u16) -> u64)]
    ToUInt64U16,
    #[sig(static "ToUInt64" (u32) -> u64)]
    ToUInt64U32,
    #[sig(static "ToUInt64" (u64) -> u64)]
    ToUInt64U64,
}
