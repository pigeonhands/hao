//! Address-based reads and writes of managed objects, shared by the backends.
//!
//! A managed object is handled as its heap address, and an instance field is
//! that address plus a byte offset (resolve offsets with
//! [`Runtime::field_offset`](crate::Runtime::field_offset)). Every access is
//! guarded by a readability probe, so a stale or unmapped pointer yields a
//! recoverable [`Error::Memory`] rather than a segfault.
//!
//! The probe catches unmapped memory, not a wrong type, a misaligned offset or a
//! page that is readable but not writable, so the address-taking functions are
//! `unsafe`. [`Field<T>`] is the typed handle: made `unsafe`ly from an object and
//! an offset, it then offers guarded [`get`](Field::get)/[`set`](Field::set)
//! (where a stale pointer stays recoverable) and unguarded
//! [`read`](Field::read)/[`write`](Field::write).

use std::marker::PhantomData;
use std::mem::size_of;
#[cfg(unix)]
use std::sync::{Mutex, OnceLock};

use crate::Error;

// ---------------------------------------------------------------------------
// Readability probe
// ---------------------------------------------------------------------------

/// The two ends of a non-blocking pipe the probe copies memory through. A
/// `write` from an unmapped address fails with `EFAULT` inside the kernel
/// instead of faulting in this process, so pushing a range through the pipe
/// (and draining it again) tells whether every byte of it is readable.
#[cfg(unix)]
struct ProbePipe {
    read_end: i32,
    write_end: i32,
}

#[cfg(unix)]
static PROBE_PIPE: OnceLock<Option<Mutex<ProbePipe>>> = OnceLock::new();

#[cfg(unix)]
fn probe_pipe() -> Option<&'static Mutex<ProbePipe>> {
    PROBE_PIPE
        .get_or_init(|| {
            let mut fds = [0i32; 2];
            if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
                return None;
            }
            for fd in fds {
                unsafe {
                    let flags = libc::fcntl(fd, libc::F_GETFL);
                    libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK);
                    libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
                }
            }
            Some(Mutex::new(ProbePipe {
                read_end: fds[0],
                write_end: fds[1],
            }))
        })
        .as_ref()
}

#[cfg(unix)]
impl ProbePipe {
    /// Copies `len` bytes at `addr` into the pipe and drains them, chunk by
    /// chunk. `false` as soon as the kernel reports a fault.
    fn copy_through(&self, addr: usize, len: usize) -> bool {
        const CHUNK: usize = 64 * 1024;
        let mut drain = [0u8; 4096];
        let mut offset = 0;
        while offset < len {
            let want = (len - offset).min(CHUNK);
            let written = unsafe {
                libc::write(self.write_end, (addr + offset) as *const libc::c_void, want)
            };
            if written <= 0 {
                if written < 0
                    && std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR)
                {
                    continue;
                }
                // EFAULT: unmapped. Anything else (a full pipe can't happen,
                // it is drained after every write) is reported the same way.
                return false;
            }
            // A short write (a pipe smaller than the chunk, or a range that
            // runs into unmapped memory) moves on from where it stopped; the
            // next write then reports the fault.
            let mut pending = written as usize;
            while pending > 0 {
                let read = unsafe {
                    libc::read(
                        self.read_end,
                        drain.as_mut_ptr().cast(),
                        pending.min(drain.len()),
                    )
                };
                if read <= 0 {
                    if read < 0
                        && std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR)
                    {
                        continue;
                    }
                    return false;
                }
                pending -= read as usize;
            }
            offset += written as usize;
        }
        true
    }
}

/// Whether every page of the `len` bytes at `addr` is committed and readable,
/// as the memory manager describes them.
#[cfg(windows)]
fn pages_readable(addr: usize, len: usize) -> bool {
    use windows_sys::Win32::System::Memory::{
        VirtualQuery, MEMORY_BASIC_INFORMATION, MEM_COMMIT, PAGE_GUARD, PAGE_NOACCESS,
    };
    let end = addr + len;
    let mut next = addr;
    while next < end {
        let mut region: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        let size = size_of::<MEMORY_BASIC_INFORMATION>();
        if unsafe { VirtualQuery(next as *const _, &mut region, size) } == 0
            || region.State != MEM_COMMIT
            || region.Protect & (PAGE_GUARD | PAGE_NOACCESS) != 0
        {
            return false;
        }
        next = region.BaseAddress as usize + region.RegionSize;
    }
    true
}

/// Best-effort check that `len` bytes at `addr` are mapped and readable. On
/// unix the range is copied through a pipe, where an unmapped byte is a kernel
/// `EFAULT` rather than a crash; on Windows the pages are looked up.
fn probe_readable(addr: usize, len: usize) -> bool {
    if addr < 0x1000 || addr.checked_add(len).is_none() {
        return false;
    }
    #[cfg(unix)]
    {
        if let Some(pipe) = probe_pipe() {
            return pipe
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .copy_through(addr, len);
        }
        true
    }
    #[cfg(windows)]
    {
        pages_readable(addr, len)
    }
    #[cfg(not(any(unix, windows)))]
    {
        true
    }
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
/// # Safety
/// `addr` must be null, unmapped (both reported as [`Error::Memory`]), or point
/// at a valid `T` — the probe catches unmapped addresses but not a wrong-typed
/// offset or a concurrent write.
pub unsafe fn read_at<T: Copy>(addr: usize) -> Result<T, Error> {
    check_readable(addr, size_of::<T>())?;
    Ok(unsafe { std::ptr::read_unaligned(addr as *const T) })
}

/// Writes a `T` at `addr` after a readability probe.
///
/// # Safety
/// `addr` must be null, unmapped (both reported as [`Error::Memory`]), or point
/// at a writable `T` that nothing else is reading or writing.
pub unsafe fn write_at<T: Copy>(addr: usize, value: T) -> Result<(), Error> {
    check_readable(addr, size_of::<T>())?;
    unsafe { std::ptr::write_unaligned(addr as *mut T, value) };
    Ok(())
}

/// Reads the pointer stored at `base + offset` (for following a reference field
/// to the object it points at).
///
/// # Safety
/// As for [`read_at`], at `base + offset`.
pub unsafe fn deref_at(base: usize, offset: i64) -> Result<usize, Error> {
    unsafe { read_at::<usize>((base as isize + offset as isize) as usize) }
}

/// Reads `count` bytes at `base + offset`.
///
/// # Safety
/// As for [`read_at`], for the `count` bytes at `base + offset`.
pub unsafe fn read_bytes_at(base: usize, offset: i64, count: usize) -> Result<Vec<u8>, Error> {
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
///
/// # Safety
/// `addr` must be null, unmapped (both reported as [`Error::Memory`]), or a
/// live `System.String` of `backend`'s runtime.
pub unsafe fn read_managed_string(addr: usize, backend: crate::Backend) -> Result<String, Error> {
    if addr == 0 {
        return Err(Error::Memory("read_string on null".into()));
    }
    let (len_off, chars_off) = match backend {
        crate::Backend::Mono => (16, 20),
        _ => (8, 12),
    };
    let len = unsafe { read_at::<i32>(addr + len_off) }?;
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
/// [`get`](Self::get)/[`set`](Self::set) probe first and return
/// [`Error::Memory`] on a stale pointer instead of crashing;
/// [`read`](Self::read)/[`write`](Self::write) skip the probe, for when the
/// object is known valid (e.g. on the engine's main thread).
#[derive(Clone, Copy)]
pub struct Field<T> {
    addr: usize,
    _marker: PhantomData<T>,
}

impl<T: Copy> Field<T> {
    /// Binds a field handle at `object + offset`.
    ///
    /// # Safety
    /// `object + offset` must be a `T` field of a managed object for as long as
    /// the handle is used — or, for the guarded [`get`](Self::get)/
    /// [`set`](Self::set), unmapped (a stale object). The GC moving the object
    /// leaves the handle pointing at the old address.
    pub unsafe fn new(object: usize, offset: usize) -> Self {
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
        unsafe { read_at::<T>(self.addr) }
    }

    /// Writes the field, probing readability first.
    pub fn set(&self, value: T) -> Result<(), Error> {
        unsafe { write_at::<T>(self.addr, value) }
    }

    /// Reads the field without the readability probe.
    ///
    /// # Safety
    /// The object must be live and mapped (not merely stale-but-recoverable).
    pub unsafe fn read(&self) -> T {
        unsafe { std::ptr::read_unaligned(self.addr as *const T) }
    }

    /// Writes the field without the readability probe.
    ///
    /// # Safety
    /// The object must be live and mapped, and nothing else may be reading or
    /// writing the field.
    pub unsafe fn write(&self, value: T) {
        unsafe { std::ptr::write_unaligned(self.addr as *mut T, value) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(any(unix, windows))]
    #[test]
    fn unmapped_addresses_are_unreadable() {
        // In no process's user memory, though not a null or low address.
        assert!(check_readable(0x7FFF_FFFF_FFFF_0000, 8).is_err());
        assert!(check_readable(0x3FFA_25FF_0000, 8).is_err());
    }

    #[test]
    fn null_and_low_addresses_are_unreadable() {
        assert!(check_readable(0, 4).is_err());
        assert!(check_readable(0x10, 4).is_err());
    }

    /// A page no access is allowed to. To the probe it is the same as an
    /// unmapped page (a kernel `EFAULT`), but unlike an unmapped one it can't
    /// be handed to another test thread's allocation mid-test.
    #[cfg(unix)]
    fn inaccessible_page() -> usize {
        unsafe {
            let page = libc::sysconf(libc::_SC_PAGESIZE) as usize;
            let addr = libc::mmap(
                std::ptr::null_mut(),
                page,
                libc::PROT_NONE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                -1,
                0,
            );
            assert_ne!(addr, libc::MAP_FAILED);
            addr as usize
        }
    }

    #[cfg(unix)]
    #[test]
    fn addresses_that_are_not_pointers_are_unreadable() {
        let addr = inaccessible_page();
        assert!(check_readable(addr, 4).is_err());
        unsafe {
            assert!(read_at::<u64>(addr).is_err());
            assert!(write_at::<u64>(addr, 1).is_err());
            assert!(read_bytes_at(addr, 0, 16).is_err());
            assert!(read_managed_string(addr, crate::Backend::Mono).is_err());
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_range_running_into_unmapped_memory_is_unreadable() {
        // Two pages, the second inaccessible: the start is readable, the
        // whole range is not.
        unsafe {
            let page = libc::sysconf(libc::_SC_PAGESIZE) as usize;
            let addr = libc::mmap(
                std::ptr::null_mut(),
                page * 2,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                -1,
                0,
            );
            assert_ne!(addr, libc::MAP_FAILED);
            let base = addr as usize;
            assert_eq!(
                libc::mprotect((base + page) as *mut libc::c_void, page, libc::PROT_NONE),
                0
            );
            assert!(check_readable(base, page).is_ok());
            assert!(check_readable(base + page - 8, 16).is_err());
            // A large in-bounds range is checked in full, not just its start.
            assert!(check_readable(base, page * 2).is_err());
            libc::munmap(addr, page * 2);
        }
    }

    #[test]
    fn large_mapped_ranges_are_readable() {
        let buf = vec![7u8; 300_000];
        assert!(check_readable(buf.as_ptr() as usize, buf.len()).is_ok());
    }

    #[test]
    fn typed_read_write_roundtrips() {
        let mut buf = [0u8; 16];
        let base = buf.as_mut_ptr() as usize;
        unsafe {
            write_at::<i32>(base + 4, 0x1234_5678).unwrap();
            assert_eq!(read_at::<i32>(base + 4).unwrap(), 0x1234_5678);
            write_at::<f32>(base + 8, 2.5).unwrap();
            assert_eq!(read_at::<f32>(base + 8).unwrap(), 2.5);
        }
    }

    #[test]
    fn field_get_set_read_write() {
        let mut buf = [0u8; 16];
        let base = buf.as_mut_ptr() as usize;
        let hp = unsafe { Field::<i32>::new(base, 8) };
        hp.set(500).unwrap();
        assert_eq!(hp.get().unwrap(), 500);
        assert_eq!(unsafe { hp.read() }, 500);
        unsafe { hp.write(999) };
        assert_eq!(hp.get().unwrap(), 999);
    }
}
