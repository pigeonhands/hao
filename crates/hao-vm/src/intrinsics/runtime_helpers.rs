//! `System.Runtime.CompilerServices.RuntimeHelpers` intrinsics.

use hao::dotnet::il::{Instruction, MemberToken, OpCode, Operand};
use hao::prelude::well_known::RuntimeHelpersMethod;

use crate::emul::Emulator;
use crate::value::{Array, Value};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Op {
    /// `RuntimeHelpers.InitializeArray(array, fieldHandle)` — fill `array` from
    /// the FieldRVA bytes of the field named by the preceding `ldtoken`.
    InitializeArray,
}

pub(super) fn recognize(m: RuntimeHelpersMethod) -> Option<Op> {
    match m {
        RuntimeHelpersMethod::InitializeArray => Some(Op::InitializeArray),
        _ => None,
    }
}

pub(super) fn apply(op: Op, emu: &mut Emulator, code: &[Instruction], pc: usize) -> Option<()> {
    match op {
        Op::InitializeArray => {
            emu.pop(); // the field handle
            let array = emu.pop();
            if let (Value::Array(a), Some(bytes)) = (array, field_rva_before(code, pc)) {
                fill_array(&a, &bytes);
            }
        }
    }
    Some(())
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
    let mut a = array.borrow_mut();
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
