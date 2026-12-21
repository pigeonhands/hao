//! Arithmetic and bit helpers: `Math`, `BitConverter` and `BitOperations`.

use super::super::{SystemNumericsType, SystemType};
use super::WellKnownMethod;
use crate::MethodRegistry;

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemType::BitConverter, member_of = WellKnownMethod::BitConverter)]
pub enum BitConverterMethod {
    #[sig(static "ToInt32" ([u8], i32) -> i32)]
    ToInt32,
    #[sig(static "ToInt64" ([u8], i32) -> i64)]
    ToInt64,
    #[sig(static "ToUInt32" ([u8], i32) -> u32)]
    ToUInt32,
    #[sig(static "ToUInt64" ([u8], i32) -> u64)]
    ToUInt64,
    #[sig(static "ToSingle" ([u8], i32) -> f32)]
    ToSingle,
    #[sig(static "ToDouble" ([u8], i32) -> f64)]
    ToDouble,
    #[sig(static "GetBytes" (i32) -> [u8])]
    GetBytesI32,
    #[sig(static "GetBytes" (i64) -> [u8])]
    GetBytesI64,
    #[sig(static "GetBytes" (bool) -> [u8])]
    GetBytesBool,
    #[sig(static "GetBytes" (char) -> [u8])]
    GetBytesChar,
    #[sig(static "GetBytes" (i16) -> [u8])]
    GetBytesI16,
    #[sig(static "GetBytes" (f64) -> [u8])]
    GetBytesF64,
    #[sig(static "ToInt16" ([u8], i32) -> i16)]
    ToInt16,
    #[sig(static "ToUInt16" ([u8], i32) -> u16)]
    ToUInt16,
    #[sig(static "ToChar" ([u8], i32) -> char)]
    ToChar,
    #[sig(static "ToBoolean" ([u8], i32) -> bool)]
    ToBoolean,
    #[sig(static "ToString" ([u8]) -> string)]
    ToStringBytes,
    #[sig(static "ToString" ([u8], i32, i32) -> string)]
    ToStringRange,
    #[sig(static "DoubleToInt64Bits" (f64) -> i64)]
    DoubleToInt64Bits,
    #[sig(static "Int64BitsToDouble" (i64) -> f64)]
    Int64BitsToDouble,
    #[sig(static "SingleToInt32Bits" (f32) -> i32)]
    SingleToInt32Bits,
    #[sig(static "Int32BitsToSingle" (i32) -> f32)]
    Int32BitsToSingle,
    #[sig(static "GetBytes" (u16) -> [u8])]
    GetBytesU16,
    #[sig(static "GetBytes" (u32) -> [u8])]
    GetBytesU32,
    #[sig(static "GetBytes" (u64) -> [u8])]
    GetBytesU64,
    #[sig(static "GetBytes" (f32) -> [u8])]
    GetBytesF32,
    #[sig(static "ToString" ([u8], i32) -> string)]
    ToStringFrom,
}

/// `System.Numerics.BitOperations`.
#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemNumericsType::BitOperations, member_of = WellKnownMethod::BitOperations)]
pub enum BitOperationsMethod {
    #[sig(static "PopCount" (u32) -> i32)]
    PopCount,
    #[sig(static "PopCount" (u64) -> i32)]
    PopCountU64,
    #[sig(static "LeadingZeroCount" (u32) -> i32)]
    LeadingZeroCount,
    #[sig(static "LeadingZeroCount" (u64) -> i32)]
    LeadingZeroCountU64,
    #[sig(static "TrailingZeroCount" (u32) -> i32)]
    TrailingZeroCount,
    #[sig(static "TrailingZeroCount" (u64) -> i32)]
    TrailingZeroCountU64,
    #[sig(static "Log2" (u32) -> i32)]
    Log2,
    #[sig(static "Log2" (u64) -> i32)]
    Log2U64,
    #[sig(static "RotateLeft" (u32, i32) -> u32)]
    RotateLeft,
    #[sig(static "RotateLeft" (u64, i32) -> u64)]
    RotateLeftU64,
    #[sig(static "RotateRight" (u32, i32) -> u32)]
    RotateRight,
    #[sig(static "RotateRight" (u64, i32) -> u64)]
    RotateRightU64,
    #[sig(static "IsPow2" (i32) -> bool)]
    IsPow2,
    #[sig(static "IsPow2" (u32) -> bool)]
    IsPow2U32,
    #[sig(static "IsPow2" (i64) -> bool)]
    IsPow2I64,
    #[sig(static "IsPow2" (u64) -> bool)]
    IsPow2U64,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemType::Math, member_of = WellKnownMethod::Math)]
pub enum MathMethod {
    #[sig(static "Max" (i32, i32) -> i32)]
    MaxI32,
    #[sig(static "Min" (i32, i32) -> i32)]
    MinI32,
    #[sig(static "Abs" (i32) -> i32)]
    AbsI32,
    #[sig(static "Sign" (i32) -> i32)]
    SignI32,
    #[sig(static "Floor" (f64) -> f64)]
    Floor,
    #[sig(static "Ceiling" (f64) -> f64)]
    Ceiling,
    #[sig(static "Round" (f64) -> f64)]
    Round,
    #[sig(static "Truncate" (f64) -> f64)]
    Truncate,
    #[sig(static "Sqrt" (f64) -> f64)]
    Sqrt,
    #[sig(static "Pow" (f64, f64) -> f64)]
    Pow,
    #[sig(static "Max" (i64, i64) -> i64)]
    MaxI64,
    #[sig(static "Max" (f64, f64) -> f64)]
    MaxF64,
    #[sig(static "Max" (u32, u32) -> u32)]
    MaxU32,
    #[sig(static "Min" (i64, i64) -> i64)]
    MinI64,
    #[sig(static "Min" (f64, f64) -> f64)]
    MinF64,
    #[sig(static "Min" (u32, u32) -> u32)]
    MinU32,
    #[sig(static "Abs" (i64) -> i64)]
    AbsI64,
    #[sig(static "Abs" (f64) -> f64)]
    AbsF64,
    #[sig(static "Sign" (f64) -> i32)]
    SignF64,
    #[sig(static "Clamp" (i32, i32, i32) -> i32)]
    ClampI32,
    #[sig(static "Clamp" (f64, f64, f64) -> f64)]
    ClampF64,
    #[sig(static "DivRem" (i32, i32, (byref i32)) -> i32)]
    DivRemI32,
    #[sig(static "DivRem" (i64, i64, (byref i64)) -> i64)]
    DivRemI64,
    #[sig(static "BigMul" (i32, i32) -> i64)]
    BigMul,
    #[sig(static "Round" (f64, i32) -> f64)]
    RoundDigits,
    #[sig(static "Round" (f64, { SystemType::MidpointRounding }) -> f64)]
    RoundMode,
    #[sig(static "Round" (f64, i32, { SystemType::MidpointRounding }) -> f64)]
    RoundDigitsMode,
    #[sig(static "Abs" (i16) -> i16)]
    AbsI16,
    #[sig(static "Abs" (i8) -> i8)]
    AbsI8,
    #[sig(static "Abs" (f32) -> f32)]
    AbsF32,
    #[sig(static "Clamp" (u8, u8, u8) -> u8)]
    ClampU8,
    #[sig(static "Clamp" (i16, i16, i16) -> i16)]
    ClampI16,
    #[sig(static "Clamp" (i64, i64, i64) -> i64)]
    ClampI64,
    #[sig(static "Clamp" (i8, i8, i8) -> i8)]
    ClampI8,
    #[sig(static "Clamp" (f32, f32, f32) -> f32)]
    ClampF32,
    #[sig(static "Clamp" (u16, u16, u16) -> u16)]
    ClampU16,
    #[sig(static "Clamp" (u32, u32, u32) -> u32)]
    ClampU32,
    #[sig(static "Clamp" (u64, u64, u64) -> u64)]
    ClampU64,
    #[sig(static "Max" (u8, u8) -> u8)]
    MaxU8,
    #[sig(static "Max" (i16, i16) -> i16)]
    MaxI16,
    #[sig(static "Max" (i8, i8) -> i8)]
    MaxI8,
    #[sig(static "Max" (f32, f32) -> f32)]
    MaxF32,
    #[sig(static "Max" (u16, u16) -> u16)]
    MaxU16,
    #[sig(static "Max" (u64, u64) -> u64)]
    MaxU64,
    #[sig(static "Min" (u8, u8) -> u8)]
    MinU8,
    #[sig(static "Min" (i16, i16) -> i16)]
    MinI16,
    #[sig(static "Min" (i8, i8) -> i8)]
    MinI8,
    #[sig(static "Min" (f32, f32) -> f32)]
    MinF32,
    #[sig(static "Min" (u16, u16) -> u16)]
    MinU16,
    #[sig(static "Min" (u64, u64) -> u64)]
    MinU64,
    #[sig(static "Sign" (i16) -> i32)]
    SignI16,
    #[sig(static "Sign" (i64) -> i32)]
    SignI64,
    #[sig(static "Sign" (i8) -> i32)]
    SignI8,
    #[sig(static "Sign" (f32) -> i32)]
    SignF32,
    #[sig(static "Min" ({ SystemType::Decimal }, { SystemType::Decimal }) -> { SystemType::Decimal })]
    MinDecimal,
    #[sig(static "Max" ({ SystemType::Decimal }, { SystemType::Decimal }) -> { SystemType::Decimal })]
    MaxDecimal,
    #[sig(static "Abs" ({ SystemType::Decimal }) -> { SystemType::Decimal })]
    AbsDecimal,
    #[sig(static "Sign" ({ SystemType::Decimal }) -> i32)]
    SignDecimal,
    #[sig(static "Round" ({ SystemType::Decimal }) -> { SystemType::Decimal })]
    RoundDecimal,
    #[sig(static "Round" ({ SystemType::Decimal }, i32) -> { SystemType::Decimal })]
    RoundDecimalDigits,
    #[sig(static "Round" ({ SystemType::Decimal }, { SystemType::MidpointRounding }) -> { SystemType::Decimal })]
    RoundDecimalMode,
    #[sig(static "Round" ({ SystemType::Decimal }, i32, { SystemType::MidpointRounding }) -> { SystemType::Decimal })]
    RoundDecimalDigitsMode,
    #[sig(static "Floor" ({ SystemType::Decimal }) -> { SystemType::Decimal })]
    FloorDecimal,
    #[sig(static "Ceiling" ({ SystemType::Decimal }) -> { SystemType::Decimal })]
    CeilingDecimal,
    #[sig(static "Truncate" ({ SystemType::Decimal }) -> { SystemType::Decimal })]
    TruncateDecimal,
    #[sig(static "Clamp" ({ SystemType::Decimal }, { SystemType::Decimal }, { SystemType::Decimal }) -> { SystemType::Decimal })]
    ClampDecimal,
}
