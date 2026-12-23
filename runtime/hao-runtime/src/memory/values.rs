//! Guarded reads and writes of values whose type is only known at run time.

use native::{Type, Value};

use super::{copy_from, copy_to};
use crate::Error;

/// Reads the value of type `ty` at `addr`: [`read_at`](super::read_at) for a
/// type chosen at run time, such as a field's type named in a config file or
/// a script. A struct is read whole. The value may be unaligned.
///
/// ```
/// use hao_runtime::memory::{read_value_at, write_value_at};
/// use native::{Type, Value};
///
/// /// The type a script calls `name`.
/// fn field_type(name: &str) -> Option<Type> {
///     Some(match name {
///         "int" => Type::I32,
///         "float" => Type::F32,
///         "ulong" => Type::U64,
///         _ => return None,
///     })
/// }
///
/// let mut health = 80.0f32;
/// let address = &raw mut health as usize;
/// let ty = field_type("float").unwrap();
/// // SAFETY: a `float` is at the address.
/// unsafe {
///     assert_eq!(read_value_at(&ty, address)?, Value::F32(80.0));
///     write_value_at(address, &Value::F32(100.0))?;
/// }
/// assert_eq!(health, 100.0);
/// # Ok::<(), hao_runtime::Error>(())
/// ```
///
/// # Safety
/// As for [`read_at`](super::read_at), for a value of type `ty`.
pub unsafe fn read_value_at(ty: &Type, addr: usize) -> Result<Value, Error> {
    // Zeroed, so that padding in a struct is initialised too.
    let mut bytes = vec![0u8; ty.size()];
    if !bytes.is_empty() {
        // SAFETY: the buffer is as long as the read.
        unsafe { copy_from(addr, bytes.as_mut_ptr(), bytes.len()) }?;
    }
    // SAFETY: the buffer holds the bytes of what the caller says is a `ty`.
    Ok(unsafe { Value::read(ty, bytes.as_ptr().cast()) })
}

/// Writes `value` at `addr`, as many bytes as its type has:
/// [`write_at`](super::write_at) for a type chosen at run time (see
/// [`read_value_at`]).
///
/// The address has to be of a value of exactly that type. An
/// [`I64`](Value::I64) written where an `int` is runs over what follows it.
///
/// # Safety
/// As for [`write_at`](super::write_at), for a value of `value`'s type. An
/// object reference is not written this way: the collector would not be told
/// of it
/// ([`ObjectHandle::write_object_field`](crate::ObjectHandle::write_object_field)
/// tells it).
pub unsafe fn write_value_at(addr: usize, value: &Value) -> Result<(), Error> {
    let size = value.ty().size();
    if size == 0 {
        return Ok(());
    }
    // SAFETY: `as_ptr` points at the value's `size` bytes.
    unsafe { copy_to(addr, value.as_ptr().cast(), size) }
}

#[cfg(test)]
mod tests {
    use native::{Struct, StructValue};

    use super::*;

    #[test]
    fn every_scalar_round_trips_unaligned() {
        let mut memory = [0u8; 32];
        let addr = memory.as_mut_ptr() as usize + 3;
        for value in [
            Value::I8(-5),
            Value::U8(251),
            Value::I16(-300),
            Value::U16(65_000),
            Value::I32(-70_000),
            Value::U32(4_000_000_000),
            Value::I64(i64::MIN + 1),
            Value::U64(u64::MAX - 1),
            Value::F32(1.5),
            Value::F64(-0.1),
            Value::Ptr(addr as *mut _),
        ] {
            // SAFETY: the buffer has room for any scalar at the address.
            let read = unsafe {
                write_value_at(addr, &value).unwrap();
                read_value_at(&value.ty(), addr).unwrap()
            };
            assert_eq!(read, value);
        }
    }

    #[test]
    fn a_value_is_read_and_written_in_its_own_width() {
        let mut memory = [0xAAu8; 8];
        let addr = memory.as_mut_ptr() as usize;
        // SAFETY: the buffer is eight bytes long.
        unsafe {
            write_value_at(addr, &Value::I32(-5)).unwrap();
            assert_eq!(read_value_at(&Type::U8, addr).unwrap(), Value::U8(0xFB));
            assert_eq!(read_value_at(&Type::I32, addr).unwrap(), Value::I32(-5));
            write_value_at(addr, &Value::U8(1)).unwrap();
        }
        assert_eq!(memory, [1, 0xFF, 0xFF, 0xFF, 0xAA, 0xAA, 0xAA, 0xAA]);
    }

    #[test]
    fn a_struct_is_read_and_written_whole() {
        let ty = Struct::builder().field(Type::F32).field(Type::I32).build();
        let mut memory = [0u8; 8];
        let addr = memory.as_mut_ptr() as usize;
        let bytes = [1.5f32.to_ne_bytes(), 7i32.to_ne_bytes()].concat();
        let value = Value::Struct(StructValue::new(ty.clone(), bytes).unwrap());
        // SAFETY: the buffer is as long as the struct.
        let read = unsafe {
            write_value_at(addr, &value).unwrap();
            read_value_at(&ty.into(), addr).unwrap()
        };
        assert_eq!(read, value);
    }

    #[test]
    fn memory_that_is_not_there_is_an_error_and_void_touches_none() {
        // SAFETY: neither address is of mapped memory.
        unsafe {
            for addr in [0, 0x7FFF_FFFF_FFFF_0000] {
                assert!(matches!(
                    read_value_at(&Type::F32, addr),
                    Err(Error::Memory(_))
                ));
                assert!(matches!(
                    write_value_at(addr, &Value::F32(2.5)),
                    Err(Error::Memory(_))
                ));
            }
            assert_eq!(read_value_at(&Type::Void, 0).unwrap(), Value::Void);
            write_value_at(0, &Value::Void).unwrap();
        }
    }
}
