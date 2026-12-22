//! `System.Runtime.CompilerServices` intrinsics: `RuntimeHelpers`, and the
//! `DefaultInterpolatedStringHandler` C# lowers `$"..."` to, which the text
//! module models with the other interpolated-string handler.

use hao::dotnet::il::{Instruction, MemberToken, OpCode, Operand};
use hao::prelude::well_known::{RuntimeHelpersMethod, WellKnownMethod};

use crate::emul::Emulator;
use crate::intrinsics::{DefaultIntrinsics, Intrinsic};
use crate::value::{Array, Value};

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
            if let (Value::Array(a), Some(bytes)) = (array, field_rva_before(code, pc)) {
                fill_array(&a, &bytes);
            }
        }
        _ => return Some(Intrinsic::Unhandled),
    }
    Some(Intrinsic::Applied)
}

/// The FieldRVA bytes of the field in the `ldtoken` immediately before `pc`.
fn field_rva_before(code: &[Instruction], pc: usize) -> Option<Vec<u8>> {
    let prev = code.get(pc.checked_sub(1)?)?;
    if prev.opcode != OpCode::Ldtoken {
        return None;
    }
    match &prev.operand {
        Operand::Token(MemberToken::Field(f)) => f.get().initial_value.clone(),
        _ => None,
    }
}

/// Fills `array` with `bytes`, unpacking little-endian per the element width
/// implied by `bytes.len() / array.len()` (1/2/4 → i32, 8 → i64).
fn fill_array(array: &Array, bytes: &[u8]) {
    let Some(mut a) = crate::provenance::write(array) else {
        return;
    };
    if a.is_empty() {
        return;
    }
    let width = bytes.len() / a.len();
    for (i, slot) in a.iter_mut().enumerate() {
        let start = i * width;
        let chunk = match bytes.get(start..start + width) {
            Some(c) => c,
            None => break,
        };
        *slot = match width {
            1 => Value::I32(chunk[0] as i32),
            2 => Value::I32(u16::from_le_bytes([chunk[0], chunk[1]]) as i32),
            4 => Value::I32(i32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]])),
            8 => Value::I64(i64::from_le_bytes(chunk.try_into().unwrap())),
            _ => Value::Unknown,
        };
    }
}
