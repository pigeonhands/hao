//! `Buffer`: byte-level access to arrays of primitives. An array's bytes are its
//! elements laid out little-endian at their element size, so these work on an
//! `int[]` or a `double[]` as on a `byte[]`. An array whose element type isn't a
//! primitive, or that holds an element not known, has no byte view: the call
//! abandons the run.

use hao::dotnet::signature::{PrimitiveType as P, TypeSig};
use hao::prelude::well_known::BufferMethod;

use super::*;
use crate::intrinsics::Intrinsic;
use crate::value::{ArrayData, FloatWidth};

pub(super) fn call(m: BufferMethod, emu: &mut Emulator) -> Option<Intrinsic> {
    match m {
        // `BlockCopy(src, srcOffset, dst, dstOffset, count)`, offsets and count
        // in bytes. Out-of-range throws in the CLR.
        BufferMethod::BlockCopy => {
            let count = usize::try_from(emu.pop().as_i32()?).ok()?;
            let dst_off = usize::try_from(emu.pop().as_i32()?).ok()?;
            let dst = array(emu.pop())?;
            let src_off = usize::try_from(emu.pop().as_i32()?).ok()?;
            let src = array(emu.pop())?;
            // Read the source first: a copy within one array must not see the
            // bytes it is writing.
            let slice = to_bytes(&src.borrow())?
                .get(src_off..src_off.checked_add(count)?)?
                .to_vec();
            let mut dst = crate::provenance::write(&dst)?;
            let mut bytes = to_bytes(&dst)?;
            bytes
                .get_mut(dst_off..dst_off.checked_add(count)?)?
                .copy_from_slice(&slice);
            write_bytes(&mut dst, &bytes)?;
        }
        BufferMethod::ByteLength => {
            let a = array(emu.pop())?;
            let a = a.borrow();
            let len = a.len().checked_mul(a.elem_size()?)?;
            emu.push(Value::I32(i32::try_from(len).ok()?));
        }
        BufferMethod::GetByte => {
            let index = usize::try_from(emu.pop().as_i32()?).ok()?;
            let a = array(emu.pop())?;
            let byte = *to_bytes(&a.borrow())?.get(index)?;
            emu.push(Value::I32(byte as i32));
        }
        BufferMethod::SetByte => {
            let value = emu.pop().as_i32()? as u8;
            let index = usize::try_from(emu.pop().as_i32()?).ok()?;
            let a = array(emu.pop())?;
            let mut a = crate::provenance::write(&a)?;
            let mut bytes = to_bytes(&a)?;
            *bytes.get_mut(index)? = value;
            write_bytes(&mut a, &bytes)?;
        }
    }
    Some(Intrinsic::Applied)
}

fn array(value: Value) -> Option<crate::value::Array> {
    match value {
        Value::Array(a) => Some(a),
        _ => None,
    }
}

fn prim(a: &ArrayData) -> Option<P> {
    match a.elem.as_ref()? {
        TypeSig::Primitive(p) => Some(*p),
        _ => None,
    }
}

/// The array's elements as little-endian bytes.
fn to_bytes(a: &ArrayData) -> Option<Vec<u8>> {
    let p = prim(a)?;
    let size = a.elem_size()?;
    let mut out = Vec::with_capacity(a.len() * size);
    for v in a.iter() {
        let raw: u64 = match (p, v) {
            (P::R4, Value::F64(f, _)) => (*f as f32).to_bits() as u64,
            (P::R8, Value::F64(f, _)) => f.to_bits(),
            (P::R4 | P::R8, _) => return None,
            (_, Value::I32(n)) => *n as u32 as u64,
            (_, Value::I64(n)) => *n as u64,
            _ => return None,
        };
        out.extend_from_slice(&raw.to_le_bytes()[..size]);
    }
    Some(out)
}

/// Replaces the array's elements with those `bytes` encode.
fn write_bytes(a: &mut ArrayData, bytes: &[u8]) -> Option<()> {
    let p = prim(a)?;
    let size = a.elem_size()?;
    let items = bytes
        .chunks_exact(size)
        .map(|chunk| {
            let mut raw = [0u8; 8];
            raw[..size].copy_from_slice(chunk);
            let raw = u64::from_le_bytes(raw);
            match p {
                P::I1 => Value::I32(raw as u8 as i8 as i32),
                P::I2 => Value::I32(raw as u16 as i16 as i32),
                P::Boolean | P::U1 | P::Char | P::U2 | P::I4 | P::U4 => {
                    Value::I32(raw as u32 as i32)
                }
                P::R4 => Value::F64(f32::from_bits(raw as u32) as f64, FloatWidth::R4),
                P::R8 => Value::F64(f64::from_bits(raw), FloatWidth::R8),
                P::I8 | P::U8 | P::I | P::U => Value::I64(raw as i64),
                // `elem_size` gives these no size.
                P::Void | P::String | P::Object | P::TypedByRef => Value::Unknown,
            }
        })
        .collect();
    a.items = items;
    Some(())
}
