//! The element types of ECMA-335 II.23.1.16, as `mono_type_get_type` gives
//! them.

use std::ffi::c_int;

pub(super) const VOID: c_int = 0x01;
pub(super) const BOOLEAN: c_int = 0x02;
pub(super) const CHAR: c_int = 0x03;
pub(super) const I1: c_int = 0x04;
pub(super) const U1: c_int = 0x05;
pub(super) const I2: c_int = 0x06;
pub(super) const U2: c_int = 0x07;
pub(super) const I4: c_int = 0x08;
pub(super) const U4: c_int = 0x09;
pub(super) const I8: c_int = 0x0a;
pub(super) const U8: c_int = 0x0b;
pub(super) const R4: c_int = 0x0c;
pub(super) const R8: c_int = 0x0d;
pub(super) const STRING: c_int = 0x0e;
pub(super) const POINTER: c_int = 0x0f;
pub(super) const VALUE_TYPE: c_int = 0x11;
pub(super) const TYPE_PARAMETER: c_int = 0x13;
pub(super) const CLASS: c_int = 0x12;
pub(super) const ARRAY: c_int = 0x14;
pub(super) const GENERIC_INSTANCE: c_int = 0x15;
pub(super) const TYPED_REFERENCE: c_int = 0x16;
pub(super) const NATIVE_INT: c_int = 0x18;
pub(super) const NATIVE_UINT: c_int = 0x19;
pub(super) const FUNCTION_POINTER: c_int = 0x1b;
pub(super) const OBJECT: c_int = 0x1c;
pub(super) const SZARRAY: c_int = 0x1d;
pub(super) const METHOD_TYPE_PARAMETER: c_int = 0x1e;
