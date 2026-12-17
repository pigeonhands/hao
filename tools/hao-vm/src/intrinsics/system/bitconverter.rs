//! `BitConverter`.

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
            emu.push(Value::byte_array(&bytes));
        }
        // To*(byte[], startIndex): read a little-endian scalar at the offset.
        _ => {
            let offset = usize::try_from(emu.pop().as_i32()?).ok()?;
            let bytes = emu.pop().as_bytes()?;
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
