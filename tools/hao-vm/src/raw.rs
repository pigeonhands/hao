//! Byte-addressed memory: what `localloc` allocates, `cpblk`/`initblk` copy
//! and fill, and an unmanaged pointer (`byte*`, `int*`) reads and writes. A
//! [`Value::BytePtr`] is a byte array and an offset into it; reading or
//! writing through it goes byte by byte, little-endian, at the access's width.

use hao::dotnet::entries::TypeDefOrRef;
use hao::dotnet::il::OpCode;
use hao::dotnet::signature::{PrimitiveType, TypeSig};
use hao::prelude::well_known::WellKnown;

use crate::value::{Array, FloatWidth, Value};

/// How many bytes an access reads or writes, and how it reads them back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Width {
    I1,
    U1,
    I2,
    U2,
    I4,
    U4,
    I8,
    R4,
    R8,
}

impl Width {
    /// The width an `ldind.*` reads.
    pub(crate) fn of_load(op: OpCode) -> Option<Width> {
        Some(match op {
            OpCode::Ldind_I1 => Width::I1,
            OpCode::Ldind_U1 => Width::U1,
            OpCode::Ldind_I2 => Width::I2,
            OpCode::Ldind_U2 => Width::U2,
            OpCode::Ldind_I4 => Width::I4,
            OpCode::Ldind_U4 => Width::U4,
            OpCode::Ldind_I8 | OpCode::Ldind_I => Width::I8,
            OpCode::Ldind_R4 => Width::R4,
            OpCode::Ldind_R8 => Width::R8,
            _ => return None,
        })
    }

    /// The width an `stind.*` writes.
    pub(crate) fn of_store(op: OpCode) -> Option<Width> {
        Some(match op {
            OpCode::Stind_I1 => Width::I1,
            OpCode::Stind_I2 => Width::I2,
            OpCode::Stind_I4 => Width::I4,
            OpCode::Stind_I8 | OpCode::Stind_I => Width::I8,
            OpCode::Stind_R4 => Width::R4,
            OpCode::Stind_R8 => Width::R8,
            _ => return None,
        })
    }

    /// The width of a value of the primitive type `ty` (an `ldobj`/`stobj`
    /// of `int`, …); `None` for any other type, which has no byte layout here.
    pub(crate) fn of_type(ty: &TypeDefOrRef) -> Option<Width> {
        let Some(WellKnown::System(_)) = ty.well_known() else {
            return None;
        };
        Self::of_primitive(PrimitiveType::from_clr_name(&ty.name())?)
    }

    fn of_primitive(primitive: PrimitiveType) -> Option<Width> {
        use PrimitiveType as P;
        Some(match primitive {
            P::I1 => Width::I1,
            P::U1 | P::Boolean => Width::U1,
            P::I2 => Width::I2,
            P::U2 | P::Char => Width::U2,
            P::I4 => Width::I4,
            P::U4 => Width::U4,
            P::I8 | P::U8 | P::I | P::U => Width::I8,
            P::R4 => Width::R4,
            P::R8 => Width::R8,
            P::Void | P::String | P::Object | P::TypedByRef => return None,
        })
    }

    /// The number of bytes.
    pub(crate) fn size(self) -> usize {
        match self {
            Width::I1 | Width::U1 => 1,
            Width::I2 | Width::U2 => 2,
            Width::I4 | Width::U4 | Width::R4 => 4,
            Width::I8 | Width::R8 => 8,
        }
    }
}

/// Whether `array` holds bytes (`byte[]`, `sbyte[]`, `bool[]`), so a pointer
/// into it can address its bytes one by one.
fn is_byte_array(array: &Array) -> bool {
    matches!(
        array.borrow().elem,
        Some(TypeSig::Primitive(
            PrimitiveType::U1 | PrimitiveType::I1 | PrimitiveType::Boolean
        ))
    )
}

/// The bytes `value` points to and the offset into them: a [`Value::BytePtr`],
/// or the address of a byte array's element (`fixed (byte* p = buffer)`).
pub(crate) fn byte_pointer(value: &Value) -> Option<(Array, usize)> {
    match value {
        Value::BytePtr(array, offset) => Some((array.clone(), *offset)),
        Value::ElemRef(array, index) if is_byte_array(array) => Some((array.clone(), *index)),
        _ => None,
    }
}

/// A zeroed block of `len` bytes, as `localloc` gives it.
pub(crate) fn allocate(len: usize) -> Value {
    let Value::Array(array) = Value::array(
        Some(TypeSig::Primitive(PrimitiveType::U1)),
        vec![Value::I32(0); len],
    ) else {
        unreachable!("Value::array builds an array");
    };
    Value::BytePtr(array, 0)
}

/// `pointer` moved by `delta` bytes; `None` past either end of its block (one
/// past the last byte is a valid pointer, as in C).
pub(crate) fn offset(pointer: &Value, delta: i64) -> Option<Value> {
    let (array, at) = byte_pointer(pointer)?;
    let len = array.borrow().len();
    let moved = usize::try_from(i64::try_from(at).ok()?.checked_add(delta)?).ok()?;
    (moved <= len).then(|| Value::BytePtr(array, moved))
}

/// The `size` bytes at `offset`, all of them known; `None` out of range or
/// for an unknown byte.
fn bytes(array: &Array, offset: usize, size: usize) -> Option<Vec<u8>> {
    let items = array.borrow();
    items
        .get(offset..offset.checked_add(size)?)?
        .iter()
        .map(|b| Some(b.as_i32()? as u8))
        .collect()
}

/// Reads a value of `width` where `pointer` points.
pub(crate) fn read(pointer: &Value, width: Width) -> Option<Value> {
    let (array, at) = byte_pointer(pointer)?;
    let b = bytes(&array, at, width.size())?;
    let mut word = [0u8; 8];
    word[..b.len()].copy_from_slice(&b);
    let raw = u64::from_le_bytes(word);
    Some(match width {
        Width::I1 => Value::I32(raw as u8 as i8 as i32),
        Width::U1 => Value::I32(raw as u8 as i32),
        Width::I2 => Value::I32(raw as u16 as i16 as i32),
        Width::U2 => Value::I32(raw as u16 as i32),
        Width::I4 | Width::U4 => Value::I32(raw as u32 as i32),
        Width::I8 => Value::I64(raw as i64),
        Width::R4 => Value::F64(f32::from_bits(raw as u32) as f64, FloatWidth::R4),
        Width::R8 => Value::F64(f64::from_bits(raw), FloatWidth::R8),
    })
}

/// Writes `value` at `width` where `pointer` points; `None` out of range or
/// for a value with no bytes here (an unknown, a reference).
pub(crate) fn write(pointer: &Value, width: Width, value: &Value) -> Option<()> {
    let (array, at) = byte_pointer(pointer)?;
    let raw: u64 = match (width, value) {
        (Width::R4, Value::F64(v, _)) => (*v as f32).to_bits() as u64,
        (Width::R8, Value::F64(v, _)) => v.to_bits(),
        (Width::R4 | Width::R8, _) => return None,
        (_, Value::I32(v)) => *v as i64 as u64,
        (_, Value::I64(v)) => *v as u64,
        _ => return None,
    };
    let size = width.size();
    let mut items = crate::provenance::write(&array)?;
    let slots = items.get_mut(at..at.checked_add(size)?)?;
    for (slot, byte) in slots.iter_mut().zip(raw.to_le_bytes()) {
        *slot = Value::I32(byte as i32);
    }
    Some(())
}

/// `cpblk`: copies `len` bytes from `source` to `destination`. The blocks may
/// overlap; the copy reads all of the source first.
pub(crate) fn copy(destination: &Value, source: &Value, len: usize) -> Option<()> {
    let (from, at) = byte_pointer(source)?;
    let block: Vec<Value> = from.borrow().get(at..at.checked_add(len)?)?.to_vec();
    let (to, at) = byte_pointer(destination)?;
    let mut items = crate::provenance::write(&to)?;
    items
        .get_mut(at..at.checked_add(len)?)?
        .clone_from_slice(&block);
    Some(())
}

/// `initblk`: sets `len` bytes at `destination` to `byte`.
pub(crate) fn fill(destination: &Value, byte: u8, len: usize) -> Option<()> {
    let (to, at) = byte_pointer(destination)?;
    let mut items = crate::provenance::write(&to)?;
    for slot in items.get_mut(at..at.checked_add(len)?)? {
        *slot = Value::I32(byte as i32);
    }
    Some(())
}
