//! Managed objects handled by address: enumerables, strings and the GC's
//! no-collection region.

use super::{wide, CoreClr, LOADER_ASSEMBLY};
use crate::error::{Error, Result};

/// `Hao.Loader::Enumerate` — `object[] Enumerate(object)`. Non-`[UnmanagedCallersOnly]`
/// so it is callable from a cooperative-mode thread; both the argument and the
/// returned `object[]` cross as the object's address.
type Enumerate = unsafe extern "system" fn(usize) -> usize;
/// `Hao.Loader::AllocString` — `object AllocString(IntPtr utf16)`. Non-`[UnmanagedCallersOnly]`,
/// so it can be called directly from a cooperative-mode thread (and through the
/// `InvokeI64` helper from any other); the returned string crosses back as its
/// raw object address.
type AllocString = unsafe extern "system" fn(usize) -> usize;

impl CoreClr {
    /// Requests a no-GC region for the next `budget` bytes of managed
    /// allocation.  Returns `true` if the runtime agreed to suppress GC.
    /// Safe to call from any thread — the managed wrapper catches exceptions.
    pub fn suppress_gc(&self, budget: i64) -> Result<bool> {
        let loader = self.loader()?;
        Ok(unsafe { (loader.suppress_gc)(budget) } != 0)
    }

    /// Ends a no-GC region previously started by [`suppress_gc`](Self::suppress_gc).
    /// No-op if no region is active (the managed wrapper catches the exception).
    pub fn resume_gc(&self) -> Result<()> {
        let loader = self.loader()?;
        unsafe { (loader.resume_gc)() };
        Ok(())
    }

    /// JIT-compiles and caches `Hao.Loader::Enumerate` so [`enumerate`](Self::enumerate)
    /// can call it from a cooperative-mode thread. Resolution goes through the
    /// `[UnmanagedCallersOnly]` loader helpers, so this MUST be called off such a
    /// thread (e.g. at init). Idempotent.
    pub fn warm_enumerate(&self) -> Result<()> {
        if self.enumerate.get().is_some() {
            return Ok(());
        }
        let ptr = self.method_pointer(LOADER_ASSEMBLY, "Hao.Loader", "Enumerate")? as usize;
        let _ = self.enumerate.set(ptr);
        Ok(())
    }

    /// Materializes any managed `IEnumerable` into the addresses of its elements,
    /// by calling the `Hao.Loader::Enumerate` helper (a JIT-compiled `foreach`)
    /// and reading the resulting `object[]`.
    ///
    /// Call [`warm_enumerate`](Self::warm_enumerate) once off a cooperative-mode
    /// thread first. On a cooperative-mode thread the array is read with no
    /// safepoint in between, so the GC can't move it; any other thread enters
    /// the helper with a GC transition and reads the array straight after.
    pub fn enumerate(&self, obj: usize) -> Result<Vec<usize>> {
        if obj == 0 {
            return Ok(Vec::new());
        }
        let ptr = *self.enumerate.get().ok_or_else(|| {
            Error::Other("Enumerate not warmed; call warm_enumerate() off the game thread".into())
        })?;
        let array = if crate::gc_mode::is_cooperative() {
            let func: Enumerate = unsafe { std::mem::transmute::<usize, Enumerate>(ptr) };
            unsafe { func(obj) }
        } else {
            self.invoke(ptr, &[obj as u64])? as usize
        };
        if array == 0 {
            return Ok(Vec::new());
        }
        // object[] layout: [MethodTable:8][length:i32 @ +8][pad][elements @ +16].
        let len = unsafe { std::ptr::read((array + 8) as *const i32) };
        if len <= 0 {
            return Ok(Vec::new());
        }
        let len = len as usize;
        let mut out = Vec::with_capacity(len);
        for i in 0..len {
            out.push(unsafe { std::ptr::read((array + 16 + i * 8) as *const usize) });
        }
        Ok(out)
    }

    /// Allocates a managed `System.String` from `value` and returns its raw
    /// object address. Resolves and caches the `Hao.Loader::AllocString` helper
    /// on first use (JIT-compiled via `method_pointer`, like `Enumerate`).
    ///
    /// The returned address is a live GC pointer with the same contract as
    /// [`enumerate`](Self::enumerate): valid until the next managed allocation or
    /// collection may move it.
    pub fn alloc_string(&self, value: &str) -> Result<usize> {
        let ptr = match self.alloc_string.get() {
            Some(ptr) => *ptr,
            None => {
                let ptr =
                    self.method_pointer(LOADER_ASSEMBLY, "Hao.Loader", "AllocString")? as usize;
                let _ = self.alloc_string.set(ptr);
                ptr
            }
        };
        // `AllocString` reads the buffer with `Marshal.PtrToStringAuto`, so it
        // must be encoded the same way as the loader's other string arguments.
        let buffer = wide(value);
        let object = if crate::gc_mode::is_cooperative() {
            let func: AllocString = unsafe { std::mem::transmute::<usize, AllocString>(ptr) };
            unsafe { func(buffer.as_ptr() as usize) }
        } else {
            // It allocates, so a thread outside managed code must enter it with
            // a GC transition.
            self.invoke(ptr, &[buffer.as_ptr() as u64])? as usize
        };
        if object == 0 {
            return Err(Error::Other(format!(
                "could not allocate a managed string for {value:?}"
            )));
        }
        Ok(object)
    }

    /// Reads a managed `System.String` at `addr` into a Rust [`String`], or
    /// `None` for the null reference. `addr` must be a live `System.String`.
    ///
    /// The CoreCLR string layout on 64-bit is `[MethodTable:8][length:i32 @ +8]
    /// [chars:u16... @ +12]`.
    pub fn read_string(&self, addr: usize) -> Option<String> {
        if addr == 0 {
            return None;
        }
        let len = unsafe { std::ptr::read((addr + 8) as *const i32) };
        if len < 0 {
            return None;
        }
        let len = len as usize;
        let chars = (addr + 12) as *const u16;
        let slice = unsafe { std::slice::from_raw_parts(chars, len) };
        Some(String::from_utf16_lossy(slice))
    }
}
