//! `System.Runtime.CompilerServices` intrinsics: `RuntimeHelpers`, and the
//! `DefaultInterpolatedStringHandler` C# lowers `$"..."` to, which the text
//! module models with the other interpolated-string handler.

use hao::dotnet::il::{Instruction, MemberToken, OpCode, Operand};
use hao::prelude::well_known::{RuntimeHelpersMethod, WellKnownMethod};

use crate::emul::Emulator;
use crate::intrinsics::{DefaultIntrinsics, Intrinsic};
use crate::value::{Array, FloatWidth, Value};
use hao::dotnet::signature::{PrimitiveType, TypeSig};

pub(super) fn call(
    method: WellKnownMethod,
    emu: &mut Emulator,
    callee: &MemberToken,
    code: &[Instruction],
    pc: usize,
    intrinsics: &DefaultIntrinsics,
) -> Option<Intrinsic> {
    match method {
        WellKnownMethod::RuntimeHelpers(m) => runtime_helpers(m, emu, code, pc),
        WellKnownMethod::DefaultInterpolatedStringHandler(_) => {
            super::text::call(method, emu, callee, intrinsics)
        }
        _ => Some(Intrinsic::Unhandled),
    }
}

fn runtime_helpers(
    m: RuntimeHelpersMethod,
    emu: &mut Emulator,
    code: &[Instruction],
    pc: usize,
) -> Option<Intrinsic> {
    match m {
        // `InitializeArray(array, fieldHandle)`: fill `array` from the FieldRVA
        // bytes of the field named by the preceding `ldtoken`.
        RuntimeHelpersMethod::InitializeArray => {
            emu.pop(); // the field handle
            let array = emu.pop();
            if let Value::Array(a) = array {
                with_field_rva_before(code, pc, |bytes| fill_array(&a, bytes));
            }
        }
        _ => return Some(Intrinsic::Unhandled),
    }
    Some(Intrinsic::Applied)
}

/// Runs `read` on the FieldRVA bytes of the field in the `ldtoken`
/// immediately before `pc`, when there is one.
fn with_field_rva_before(code: &[Instruction], pc: usize, read: impl FnOnce(&[u8])) {
    let Some(prev) = pc.checked_sub(1).and_then(|at| code.get(at)) else {
        return;
    };
    if prev.opcode != OpCode::Ldtoken {
        return;
    }
    if let Operand::Token(MemberToken::Field(field)) = &prev.operand {
        if let Some(bytes) = &field.get().initial_value {
            read(bytes);
        }
    }
}

/// Fills `array` with `bytes`, each element decoded little-endian as the
/// array's element type holds it: a `float[]` from IEEE singles, a `short[]`
/// sign-extended. An array of unknown element type is read by the width
/// `bytes.len() / array.len()` implies (1, 2 or 4 bytes an `int32`, 8 an
/// `int64`).
fn fill_array(array: &Array, bytes: &[u8]) {
    let Some(mut a) = crate::provenance::write(array) else {
        return;
    };
    if a.is_empty() {
        return;
    }
    let primitive = match &a.elem {
        Some(TypeSig::Primitive(primitive)) => Some(*primitive),
        _ => None,
    };
    let width = match a.elem_size() {
        Some(width) => width,
        None => bytes.len() / a.len(),
    };
    // Bytes, the usual case, without assembling a word for each.
    if width == 1 {
        let signed = primitive == Some(PrimitiveType::I1);
        for (slot, &byte) in a.iter_mut().zip(bytes) {
            let value = if signed {
                byte as i8 as i32
            } else {
                byte.into()
            };
            *slot = Value::I32(value);
        }
        return;
    }
    for (i, slot) in a.iter_mut().enumerate() {
        let Some(chunk) = bytes.get(i * width..(i + 1) * width) else {
            break;
        };
        let mut word = [0u8; 8];
        word[..width.min(8)].copy_from_slice(&chunk[..width.min(8)]);
        let raw = u64::from_le_bytes(word);
        *slot = match (primitive, width) {
            (Some(PrimitiveType::R4), 4) => {
                Value::F64(f32::from_bits(raw as u32) as f64, FloatWidth::R4)
            }
            (Some(PrimitiveType::R8), 8) => Value::F64(f64::from_bits(raw), FloatWidth::R8),
            (Some(primitive), 1 | 2 | 4) => {
                crate::storage::stored_as_primitive(Value::I32(raw as u32 as i32), primitive)
            }
            (None, 1 | 2 | 4) => Value::I32(raw as u32 as i32),
            (_, 8) => Value::I64(raw as i64),
            _ => Value::Unknown,
        };
    }
}
