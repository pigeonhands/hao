//! `BitConverter`, and the byte-array helpers shared with `Convert`.

use super::*;

// --------------------------------------------------------- BitConverter ------

pub(super) fn bitconverter_apply(op: Op, emu: &mut Emulator) -> Option<()> {
    match op {
        Op::BcGetBytes => {
            // GetBytes(int) or GetBytes(long): little-endian bytes.
            let bytes = match emu.pop() {
                Value::I32(n) => n.to_le_bytes().to_vec(),
                Value::I64(n) => n.to_le_bytes().to_vec(),
                _ => return None,
            };
            emu.push(bytes_to_array(&bytes));
        }
        // To*(byte[], startIndex): read a little-endian scalar at the offset.
        _ => {
            let offset = usize::try_from(emu.pop().as_i32()?).ok()?;
            let bytes = array_bytes(&emu.pop())?;
            let out = match op {
                Op::BcTo4Int => Value::I32(i32::from_le_bytes(le4(&bytes, offset)?)),
                Op::BcTo8Int => Value::I64(i64::from_le_bytes(le8(&bytes, offset)?)),
                Op::BcToSingle => Value::F64(
                    f32::from_le_bytes(le4(&bytes, offset)?) as f64,
                    FloatWidth::R4,
                ),
                Op::BcToDouble => {
                    Value::F64(f64::from_le_bytes(le8(&bytes, offset)?), FloatWidth::R8)
                }
                _ => unreachable!(),
            };
            emu.push(out);
        }
    }
    Some(())
}

pub(super) fn le4(bytes: &[u8], offset: usize) -> Option<[u8; 4]> {
    bytes.get(offset..offset + 4)?.try_into().ok()
}

pub(super) fn le8(bytes: &[u8], offset: usize) -> Option<[u8; 8]> {
    bytes.get(offset..offset + 8)?.try_into().ok()
}

// -------------------------------------------------- shared byte[] helpers ----

/// The low byte of each element of a byte-array value.
pub(super) fn array_bytes(value: &Value) -> Option<Vec<u8>> {
    match value {
        Value::Array(a) => Some(
            a.borrow()
                .iter()
                .map(|v| v.as_i32().unwrap_or(0) as u8)
                .collect(),
        ),
        _ => None,
    }
}

/// A `byte[]` [`Value`] from raw bytes (one `I32` element per byte).
pub(super) fn bytes_to_array(bytes: &[u8]) -> Value {
    Value::Array(std::rc::Rc::new(std::cell::RefCell::new(
        bytes.iter().map(|&b| Value::I32(b as i32)).collect(),
    )))
}
