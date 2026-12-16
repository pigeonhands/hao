//! Address-based reads and writes of managed objects, shared by the backends.
//!
//! A managed object is handled as its heap address, and an instance field is
//! that address plus a byte offset (resolve offsets with
//! [`Runtime::field_offset`](crate::Runtime::field_offset)). Every access is
//! guarded by a readability probe, so a stale or unmapped pointer yields a
//! recoverable [`Error::Memory`] rather than a segfault.
//!
//! [`Field<T>`] is the ergonomic handle: it both [`Deref`]s to the live value
//! (raw, for code that knows the object is valid) and offers guarded
//! [`get`](Field::get)/[`set`](Field::set) (for speculative offsets, where a
//! stale pointer must stay recoverable).

use std::marker::PhantomData;
use std::mem::size_of;
use std::ops::{Deref, DerefMut};
#[cfg(unix)]
use std::sync::OnceLock;

use crate::Error;

// ---------------------------------------------------------------------------
// Readability probe
// ---------------------------------------------------------------------------

#[cfg(unix)]
static PROBE_FD: OnceLock<Option<i32>> = OnceLock::new();

#[cfg(unix)]
fn probe_fd() -> Option<i32> {
    *PROBE_FD.get_or_init(|| {
        let fd = unsafe { libc::open(c"/dev/null".as_ptr(), libc::O_WRONLY) };
        (fd >= 0).then_some(fd)
    })
}

/// Best-effort check that `len` bytes at `addr` are mapped. On unix this writes
/// the range to `/dev/null` (a kernel `EFAULT` on a bad address rather than a
/// crash); elsewhere only a low-address guard applies.
#[cfg_attr(not(unix), allow(unused_variables, clippy::needless_bool))]
fn probe_readable(addr: usize, len: usize) -> bool {
    if addr < 0x1000 {
        return false;
    }
    #[cfg(unix)]
    {
        if let Some(fd) = probe_fd() {
            return unsafe { libc::write(fd, addr as *const libc::c_void, len) } == len as isize;
        }
    }
    true
}

/// Validates that `len` bytes at `addr` are readable, returning [`Error::Memory`]
/// for a null pointer or a stale/unmapped address.
pub fn check_readable(addr: usize, len: usize) -> Result<(), Error> {
    if addr == 0 {
        return Err(Error::Memory("null pointer".into()));
    }
    if !probe_readable(addr, len) {
        return Err(Error::Memory(format!(
            "stale reference at 0x{addr:x} ({len} bytes)"
        )));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Typed reads/writes at an absolute address
// ---------------------------------------------------------------------------

/// Reads a `T` at `addr` after a readability probe. `T` must be a plain
/// value type (`Copy`, no padding invariants) — the managed field types this is
/// used for (`i32`, `f32`, pointers, …) all qualify.
///
/// # Safety-relevant contract
/// `addr` must point at a `T` of the managed object; the probe catches unmapped
/// addresses but not a wrong-typed offset.
pub fn read_at<T: Copy>(addr: usize) -> Result<T, Error> {
    check_readable(addr, size_of::<T>())?;
    Ok(unsafe { std::ptr::read_unaligned(addr as *const T) })
}

/// Writes a `T` at `addr` after a readability probe.
pub fn write_at<T: Copy>(addr: usize, value: T) -> Result<(), Error> {
    check_readable(addr, size_of::<T>())?;
    unsafe { std::ptr::write_unaligned(addr as *mut T, value) };
    Ok(())
}

/// Reads the pointer stored at `base + offset` (for following a reference field
/// to the object it points at).
pub fn deref_at(base: usize, offset: i64) -> Result<usize, Error> {
    read_at::<usize>((base as isize + offset as isize) as usize)
}

/// Reads `count` bytes at `base + offset`.
pub fn read_bytes_at(base: usize, offset: i64, count: usize) -> Result<Vec<u8>, Error> {
    let addr = (base as isize + offset as isize) as usize;
    check_readable(addr, count.max(1))?;
    Ok(unsafe { std::slice::from_raw_parts(addr as *const u8, count).to_vec() })
}

// ---------------------------------------------------------------------------
// Managed `System.String` decode (layout chosen from the backend)
// ---------------------------------------------------------------------------

/// Reads a managed `System.String` at `addr` into a Rust `String`. The object
/// layout is picked from `backend`: CoreCLR stores
/// `[MethodTable:8][length:i32][UTF-16…]`; Mono stores a 16-byte `MonoObject`
/// header then `[length:i32][UTF-16…]`.
pub fn read_managed_string(addr: usize, backend: crate::Backend) -> Result<String, Error> {
    if addr == 0 {
        return Err(Error::Memory("read_string on null".into()));
    }
    let (len_off, chars_off) = match backend {
        crate::Backend::Mono => (16, 20),
        _ => (8, 12),
    };
    let len = read_at::<i32>(addr + len_off)?;
    if len <= 0 || len > 1_000_000 {
        return Ok(String::new());
    }
    let chars_addr = addr + chars_off;
    let byte_len = len as usize * 2;
    check_readable(chars_addr, byte_len)?;
    let slice = unsafe { std::slice::from_raw_parts(chars_addr as *const u16, len as usize) };
    Ok(String::from_utf16_lossy(slice))
}

// ---------------------------------------------------------------------------
// Field<T> — a typed handle to one instance field
// ---------------------------------------------------------------------------

/// A typed handle to an instance field at a fixed address (`object + offset`),
/// resolved via [`Runtime::field_offset`](crate::Runtime::field_offset).
///
/// It [`Deref`]s / [`DerefMut`]s straight to the `T` living in the object, so
/// field access reads like a normal field (`*body.hp`, `*body.hp = 500.0`) —
/// raw, for when the object is known valid (e.g. on the engine's main thread).
/// For speculative offsets, [`get`](Self::get)/[`set`](Self::set) probe first
/// and return [`Error::Memory`] on a stale pointer instead of crashing.
#[derive(Clone, Copy)]
pub struct Field<T> {
    addr: usize,
    _marker: PhantomData<T>,
}

impl<T: Copy> Field<T> {
    /// Binds a field handle at `object + offset`.
    pub fn new(object: usize, offset: usize) -> Self {
        Self {
            addr: object + offset,
            _marker: PhantomData,
        }
    }

    /// The absolute address of the field.
    pub fn address(&self) -> usize {
        self.addr
    }

    /// Reads the field, probing readability first.
    pub fn get(&self) -> Result<T, Error> {
        read_at::<T>(self.addr)
    }

    /// Writes the field, probing readability first.
    pub fn set(&self, value: T) -> Result<(), Error> {
        write_at::<T>(self.addr, value)
    }
}

impl<T> Deref for Field<T> {
    type Target = T;
    fn deref(&self) -> &T {
        unsafe { &*(self.addr as *const T) }
    }
}

impl<T> DerefMut for Field<T> {
    fn deref_mut(&mut self) -> &mut T {
        unsafe { &mut *(self.addr as *mut T) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn null_and_low_addresses_are_unreadable() {
        assert!(check_readable(0, 4).is_err());
        assert!(check_readable(0x10, 4).is_err());
    }

    #[test]
    fn typed_read_write_roundtrips() {
        let mut buf = [0u8; 16];
        let base = buf.as_mut_ptr() as usize;
        write_at::<i32>(base + 4, 0x1234_5678).unwrap();
        assert_eq!(read_at::<i32>(base + 4).unwrap(), 0x1234_5678);
        write_at::<f32>(base + 8, 2.5).unwrap();
        assert_eq!(read_at::<f32>(base + 8).unwrap(), 2.5);
    }

    #[test]
    fn field_get_set_and_deref() {
        let mut buf = [0u8; 16];
        let base = buf.as_mut_ptr() as usize;
        let hp = Field::<i32>::new(base, 8);
        hp.set(500).unwrap();
        assert_eq!(hp.get().unwrap(), 500);
        assert_eq!(*hp, 500);
        let mut hp = hp;
        *hp = 999;
        assert_eq!(hp.get().unwrap(), 999);
    }
}
