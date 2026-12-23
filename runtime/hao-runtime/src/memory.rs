//! Address-based reads and writes of managed objects, shared by the backends.
//!
//! A managed object is handled as its heap address, and an instance field is
//! that address plus a byte offset (resolve offsets with
//! [`Runtime::field_offset`](crate::Runtime::field_offset)). Every access is
//! guarded, so a stale or unmapped pointer yields a recoverable
//! [`Error::Memory`] rather than a segfault. On Linux the kernel does the copy
//! and reports a byte it can't reach, so checking and copying are one step and
//! a write to a read-only page is an error too. On other systems the range is
//! probed and then copied: memory unmapped between the two still faults, and
//! only readability is checked before a write.
//!
//! The guard catches inaccessible memory, not a wrong type or a misaligned
//! offset, so the address-taking functions are `unsafe`. [`Field<T>`] is the
//! typed handle: made `unsafe`ly from an object and an offset, it then offers
//! guarded [`get`](Field::get)/[`set`](Field::set)
//! (where a stale pointer stays recoverable) and unguarded
//! [`read`](Field::read)/[`write`](Field::write). A type only known at run time
//! is read and written with [`read_value_at`] and [`write_value_at`].

mod values;

pub use values::{read_value_at, write_value_at};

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

/// Copies between this process's own memory through the kernel
/// (`process_vm_readv`/`process_vm_writev` on itself): a byte that can't be
/// read, or written, is an `EFAULT` from the call instead of a fault here, and
/// the bytes are checked and copied in the same step.
#[cfg(target_os = "linux")]
mod kernel_copy {
    use std::sync::{
        atomic::{AtomicBool, AtomicI32, Ordering},
        Once,
    };

    /// Set once the kernel refuses the calls themselves (a seccomp filter, a
    /// kernel built without them); the callers fall back to probing.
    static UNAVAILABLE: AtomicBool = AtomicBool::new(false);

    /// This process's id, asked for once: the question is a system call of
    /// its own, a large part of what a small copy costs. A forked child has
    /// its own id (and its own memory), so forking forgets it.
    fn own_pid() -> libc::pid_t {
        static PID: AtomicI32 = AtomicI32::new(0);
        static FORGET_IN_CHILD: Once = Once::new();
        extern "C" fn forget() {
            PID.store(0, Ordering::Relaxed);
        }
        match PID.load(Ordering::Relaxed) {
            0 => {
                FORGET_IN_CHILD.call_once(|| unsafe {
                    libc::pthread_atfork(None, None, Some(forget));
                });
                let pid = unsafe { libc::getpid() };
                PID.store(pid, Ordering::Relaxed);
                pid
            }
            pid => pid,
        }
    }

    /// Which way a copy goes.
    #[derive(Clone, Copy)]
    pub enum Direction {
        /// From the guarded address into a local buffer.
        Read,
        /// From a local buffer to the guarded address.
        Write,
    }

    /// Copies `len` bytes between `guarded` (which may be unmapped or
    /// protected) and `local` (which must be valid). `Some(true)` when all of
    /// it was copied, `Some(false)` when `guarded` can't be accessed, `None`
    /// when the kernel doesn't offer the call.
    ///
    /// # Safety
    /// `local` must be valid for `len` bytes, for writing when reading and
    /// for reading when writing.
    pub unsafe fn copy(
        direction: Direction,
        guarded: usize,
        local: *mut u8,
        len: usize,
    ) -> Option<bool> {
        if UNAVAILABLE.load(Ordering::Relaxed) {
            return None;
        }
        let mut done = 0;
        while done < len {
            let local_part = libc::iovec {
                iov_base: unsafe { local.add(done) }.cast(),
                iov_len: len - done,
            };
            let guarded_part = libc::iovec {
                iov_base: (guarded + done) as *mut libc::c_void,
                iov_len: len - done,
            };
            let pid = own_pid();
            let copied = unsafe {
                match direction {
                    Direction::Read => {
                        libc::process_vm_readv(pid, &local_part, 1, &guarded_part, 1, 0)
                    }
                    Direction::Write => {
                        libc::process_vm_writev(pid, &local_part, 1, &guarded_part, 1, 0)
                    }
                }
            };
            match copied {
                // A partial copy stopped at a page that can't be accessed; the
                // next call, starting there, says so.
                copied if copied > 0 => done += copied as usize,
                0 => return Some(false),
                _ => match std::io::Error::last_os_error().raw_os_error() {
                    Some(libc::EFAULT) => return Some(false),
                    Some(libc::ENOSYS | libc::EPERM) => {
                        UNAVAILABLE.store(true, Ordering::Relaxed);
                        return None;
                    }
                    // Not an answer about the memory (`EINVAL`, `ENOMEM`):
                    // leave it to the probe.
                    _ => return None,
                },
            }
        }
        Some(true)
    }
}

/// Best-effort check that `len` bytes at `addr` are mapped and readable, by
/// looking rather than copying. On unix the range is pushed through a pipe,
/// where an unmapped byte is a kernel `EFAULT` rather than a crash; on Windows
/// the pages are looked up.
fn probe_readable(addr: usize, len: usize) -> bool {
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

/// Whether `addr..addr + len` could be a range of this process's memory at
/// all: not null or in the first page, and not wrapping the address space.
fn plausible(addr: usize, len: usize) -> bool {
    addr >= 0x1000 && addr.checked_add(len).is_some()
}

fn stale(addr: usize, len: usize) -> Error {
    match addr {
        0 => Error::Memory("null pointer".into()),
        _ => Error::Memory(format!("stale reference at 0x{addr:x} ({len} bytes)")),
    }
}

/// Copies the `len` bytes at `addr` to `destination`, or reports
/// [`Error::Memory`] if they can't all be read. Where the kernel copies
/// (Linux) the check and the copy are one step; elsewhere the range is probed
/// and then copied, and can be unmapped in between.
///
/// # Safety
/// `destination` must be valid for writing `len` bytes.
unsafe fn copy_from(addr: usize, destination: *mut u8, len: usize) -> Result<(), Error> {
    if !plausible(addr, len) {
        return Err(stale(addr, len));
    }
    #[cfg(target_os = "linux")]
    match unsafe { kernel_copy::copy(kernel_copy::Direction::Read, addr, destination, len) } {
        Some(true) => return Ok(()),
        Some(false) => return Err(stale(addr, len)),
        None => {}
    }
    if !probe_readable(addr, len) {
        return Err(stale(addr, len));
    }
    unsafe { std::ptr::copy_nonoverlapping(addr as *const u8, destination, len) };
    Ok(())
}

/// Copies `len` bytes from `source` to `addr`, or reports [`Error::Memory`] if
/// they can't all be written. Where the kernel copies (Linux) a page that is
/// mapped but not writable is an error too; elsewhere only readability is
/// probed first.
///
/// # Safety
/// `source` must be valid for reading `len` bytes.
unsafe fn copy_to(addr: usize, source: *const u8, len: usize) -> Result<(), Error> {
    if !plausible(addr, len) {
        return Err(stale(addr, len));
    }
    #[cfg(target_os = "linux")]
    match unsafe { kernel_copy::copy(kernel_copy::Direction::Write, addr, source.cast_mut(), len) }
    {
        Some(true) => return Ok(()),
        Some(false) => return Err(stale(addr, len)),
        None => {}
    }
    if !probe_readable(addr, len) {
        return Err(stale(addr, len));
    }
    unsafe { std::ptr::copy_nonoverlapping(source, addr as *mut u8, len) };
    Ok(())
}

/// Validates that `len` bytes at `addr` are readable, returning [`Error::Memory`]
/// for a null pointer or a stale/unmapped address.
///
/// The answer is about now: the range can be unmapped before a later read.
/// The reading functions here ([`read_at`], [`read_bytes_at`]) check as they
/// copy instead.
pub fn check_readable(addr: usize, len: usize) -> Result<(), Error> {
    if !plausible(addr, len) {
        return Err(stale(addr, len));
    }
    #[cfg(target_os = "linux")]
    {
        // Read into a scratch buffer, a piece at a time.
        let mut scratch = [0u8; 4096];
        let mut checked = 0;
        let mut answered = true;
        while checked < len {
            let piece = (len - checked).min(scratch.len());
            match unsafe {
                kernel_copy::copy(
                    kernel_copy::Direction::Read,
                    addr + checked,
                    scratch.as_mut_ptr(),
                    piece,
                )
            } {
                Some(true) => checked += piece,
                Some(false) => return Err(stale(addr, len)),
                None => {
                    answered = false;
                    break;
                }
            }
        }
        if answered {
            return Ok(());
        }
    }
    match probe_readable(addr, len) {
        true => Ok(()),
        false => Err(stale(addr, len)),
    }
}

// ---------------------------------------------------------------------------
// Typed reads/writes at an absolute address// ---------------------------------------------------------------------------
// Typed reads/writes at an absolute address
// ---------------------------------------------------------------------------

/// Reads a `T` at `addr`, guarded against an unmapped address. `T` must be a plain
/// value type (`Copy`, no padding invariants) — the managed field types this is
/// used for (`i32`, `f32`, pointers, …) all qualify.
///
/// # Safety
/// `addr` must be null, unmapped (both reported as [`Error::Memory`]), or point
/// at a valid `T` — the probe catches unmapped addresses but not a wrong-typed
/// offset or a concurrent write.
pub unsafe fn read_at<T: Copy>(addr: usize) -> Result<T, Error> {
    let mut value = std::mem::MaybeUninit::<T>::uninit();
    unsafe { copy_from(addr, value.as_mut_ptr().cast(), size_of::<T>()) }?;
    // SAFETY: every byte was copied from what the caller says is a `T`.
    Ok(unsafe { value.assume_init() })
}

/// Writes a `T` at `addr`, guarded against an unmapped address (and, on
/// Linux, a page that isn't writable).
///
/// # Safety
/// `addr` must be null, unmapped (both reported as [`Error::Memory`]), or point
/// at a writable `T` that nothing else is reading or writing.
pub unsafe fn write_at<T: Copy>(addr: usize, value: T) -> Result<(), Error> {
    unsafe { copy_to(addr, std::ptr::from_ref(&value).cast(), size_of::<T>()) }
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
    if count == 0 {
        // An empty read still says whether the address is one.
        return check_readable(addr, 1).map(|()| Vec::new());
    }
    let mut bytes = vec![0u8; count];
    unsafe { copy_from(addr, bytes.as_mut_ptr(), count) }?;
    Ok(bytes)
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
    let mut chars = vec![0u16; len as usize];
    unsafe {
        copy_from(
            addr + chars_off,
            chars.as_mut_ptr().cast(),
            len as usize * 2,
        )
    }?;
    Ok(String::from_utf16_lossy(&chars))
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

    /// The probe used where the kernel doesn't copy gives the same answers.
    #[cfg(unix)]
    #[test]
    fn the_pipe_probe_tells_mapped_from_inaccessible() {
        let value = 5u64;
        assert!(probe_readable(std::ptr::from_ref(&value) as usize, 8));
        assert!(!probe_readable(inaccessible_page(), 8));
    }

    /// A forked child reads its own memory, not the memory of the process
    /// that was reading before the fork.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_forked_child_reads_its_own_memory() {
        let mut value = 5u64;
        let address = std::ptr::from_mut(&mut value) as usize;
        assert_eq!(unsafe { read_at::<u64>(address) }.unwrap(), 5);
        let child = unsafe { libc::fork() };
        assert!(child >= 0);
        if child == 0 {
            // Only async-signal-safe work from here to `_exit`.
            unsafe { std::ptr::write_volatile(address as *mut u64, 9) };
            let read = unsafe { read_at::<u64>(address) };
            unsafe { libc::_exit(if matches!(read, Ok(9)) { 0 } else { 1 }) };
        }
        let mut status = 0;
        assert_eq!(unsafe { libc::waitpid(child, &mut status, 0) }, child);
        assert!(libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == 0);
        assert_eq!(value, 5);
    }

    /// A mapped page that can be read but not written.
    #[cfg(target_os = "linux")]
    fn read_only_page() -> usize {
        let page = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                4096,
                libc::PROT_READ,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                -1,
                0,
            )
        };
        assert_ne!(page, libc::MAP_FAILED);
        page as usize
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn a_write_to_a_read_only_page_is_an_error() {
        let page = read_only_page();
        assert_eq!(unsafe { read_at::<u64>(page) }.unwrap(), 0);
        assert!(matches!(
            unsafe { write_at::<u64>(page, 7) },
            Err(Error::Memory(_))
        ));
        assert_eq!(unsafe { read_at::<u64>(page) }.unwrap(), 0);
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
