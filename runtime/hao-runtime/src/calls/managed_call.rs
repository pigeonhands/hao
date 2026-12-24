//! Calls into a JIT-compiled managed method by native entry point, routed by
//! the calling thread's GC mode (see [`crate::gc_mode`]).
//!
//! On CoreCLR, a thread outside managed code goes through the loader's
//! `[UnmanagedCallersOnly]` invoke helpers, which make the GC transition; a
//! thread already in cooperative mode (a raw detour) calls the entry point
//! directly, since it can't re-enter through those helpers. Mono has no such
//! split here: every call is direct.
//!
//! The direct calls go through a function pointer typed with the real Rust
//! types, so floats and small all-float structs land in vector registers.

use crate::{Result, Runtime};

impl Runtime {
    /// The CoreCLR whose invoke helpers this thread's calls go through, or
    /// `None` to call the entry point directly (a cooperative thread, or Mono).
    #[cfg(feature = "coreclr")]
    fn invoke_route(&self) -> Option<&crate::coreclr::CoreClr> {
        self.0
            .as_coreclr()
            .filter(|_| !crate::gc_mode::is_cooperative())
    }

    /// The CoreCLR backend regardless of the thread's GC mode (unlike
    /// [`invoke_route`](Self::invoke_route), which is `None` in cooperative
    /// mode); `None` on Mono. Used by the `try_call*` family, which choose the
    /// right invoke path themselves.
    #[cfg(feature = "coreclr")]
    fn coreclr_backend(&self) -> Option<&crate::coreclr::CoreClr> {
        self.0.as_coreclr()
    }

    /// Calls `ptr` with up to six integer/pointer arguments, returning the raw
    /// integer return register.
    pub(crate) fn call_integers(&self, ptr: usize, args: &[u64]) -> Result<u64> {
        #[cfg(feature = "coreclr")]
        if let Some(clr) = self.invoke_route() {
            return clr.invoke(ptr, args);
        }
        Ok(self.in_managed_code(|| unsafe { crate::jit::call_native(ptr, args) })?)
    }

    /// As [`call_integers`](Self::call_integers), for a `double` return.
    pub(crate) fn call_returning_f64(&self, ptr: usize, args: &[u64]) -> Result<f64> {
        #[cfg(feature = "coreclr")]
        if let Some(clr) = self.invoke_route() {
            return clr.invoke_float(ptr, args);
        }
        Ok(self.in_managed_code(|| unsafe { crate::jit::call_native_float(ptr, args) })?)
    }

    /// Calls `ptr` with up to six integer/pointer arguments, reporting a
    /// managed exception the call throws as
    /// [`Error::Managed`](crate::Error::Managed) on either kind of thread.
    ///
    /// On CoreCLR the route follows the calling thread's GC mode (see
    /// [`gc_mode`](crate::gc_mode)): a thread outside managed code goes through
    /// the same `[UnmanagedCallersOnly]` helper as [`invoke`](Self::invoke); a
    /// thread marked cooperative calls a managed `try`/`catch` wrapper
    /// directly, since it can't enter that helper. The wrapper has to be
    /// compiled beforehand with [`warm_try_call`](Self::warm_try_call), off the
    /// cooperative thread; without it the cooperative route is a plain direct
    /// call and an exception unwinds into the caller. Mono always calls
    /// directly.
    ///
    /// # Safety
    /// As for [`invoke`](Self::invoke): `ptr` is a native-callable managed
    /// method taking `args.len()` integer or pointer arguments, and `args` are
    /// valid for it.
    pub unsafe fn try_call_integers(&self, ptr: usize, args: &[u64]) -> Result<u64> {
        #[cfg(feature = "coreclr")]
        if let Some(clr) = self.coreclr_backend() {
            return clr.try_call(ptr, args);
        }
        Ok(self.in_managed_code(|| unsafe { crate::jit::call_native(ptr, args) })?)
    }

    /// As [`try_call_integers`](Self::try_call_integers), for a `double` return.
    ///
    /// # Safety
    /// As for [`try_call_integers`](Self::try_call_integers), for a method
    /// returning a float.
    pub unsafe fn try_call_f64(&self, ptr: usize, args: &[u64]) -> Result<f64> {
        #[cfg(feature = "coreclr")]
        if let Some(clr) = self.coreclr_backend() {
            return clr.try_call_float(ptr, args);
        }
        Ok(self.in_managed_code(|| unsafe { crate::jit::call_native_float(ptr, args) })?)
    }

    /// Prepares [`try_call_integers`](Self::try_call_integers),
    /// [`try_call_f64`](Self::try_call_f64),
    /// [`try_call_void_f32`](Self::try_call_void_f32) and
    /// [`try_call_void_f64`](Self::try_call_void_f64) for use from a
    /// cooperative-mode thread by JIT-compiling their managed `try`/`catch`
    /// wrappers now. Call once off the hook thread (e.g. at init); a no-op on
    /// Mono and when there is no CoreCLR. Idempotent.
    pub fn warm_try_call(&self) -> Result<()> {
        #[cfg(feature = "coreclr")]
        if let Some(clr) = self.coreclr_backend() {
            clr.warm_try_call()?;
        }
        Ok(())
    }

    /// Calls the parameterless instance method `ptr` on `instance`, returning
    /// a `float`.
    pub(crate) fn call_returning_f32(&self, ptr: usize, instance: u64) -> Result<f32> {
        #[cfg(feature = "coreclr")]
        if let Some(clr) = self.invoke_route() {
            return clr.invoke_f32(ptr, &[instance]);
        }
        Ok(self.in_managed_code(|| unsafe { get_f32(ptr, instance) }))
    }

    /// As [`call_integers`](Self::call_integers), for a 4×`float` struct
    /// return (read from xmm0+xmm1 on the direct path, as SysV returns it).
    pub(crate) fn call_returning_f32x4(&self, ptr: usize, args: &[u64]) -> Result<[f32; 4]> {
        #[cfg(feature = "coreclr")]
        if let Some(clr) = self.invoke_route() {
            return clr.invoke_f32x4(ptr, args);
        }
        Ok(self.in_managed_code(|| unsafe { crate::jit::call_native_f32x4(ptr, args) })?)
    }

    /// Calls the parameterless instance method `ptr` on `instance`, returning
    /// a struct of two `float`s.
    pub(crate) fn call_returning_f32x2(&self, ptr: usize, instance: u64) -> Result<[f32; 2]> {
        #[cfg(feature = "coreclr")]
        if let Some(clr) = self.invoke_route() {
            return clr.invoke_f32x2(ptr, instance);
        }
        Ok(self.in_managed_code(|| unsafe { get_f32x2(ptr, instance) }))
    }

    /// Calls the parameterless instance method `ptr` on `instance`, returning
    /// a struct of three `float`s.
    pub(crate) fn call_returning_f32x3(&self, ptr: usize, instance: u64) -> Result<[f32; 3]> {
        #[cfg(feature = "coreclr")]
        if let Some(clr) = self.invoke_route() {
            return clr.invoke_f32x3(ptr, instance);
        }
        Ok(self.in_managed_code(|| unsafe { get_f32x3(ptr, instance) }))
    }

    /// Calls the instance method `ptr` on `instance` with one `float`.
    pub(crate) fn call_with_f32(&self, ptr: usize, instance: u64, value: f32) -> Result<()> {
        #[cfg(feature = "coreclr")]
        if let Some(clr) = self.invoke_route() {
            return clr.invoke_with_f32(ptr, instance, value);
        }
        self.in_managed_code(|| unsafe { with_f32(ptr, instance, value) });
        Ok(())
    }

    /// Calls the instance method `ptr` on `instance` with one `double`.
    pub(crate) fn call_with_f64(&self, ptr: usize, instance: u64, value: f64) -> Result<()> {
        #[cfg(feature = "coreclr")]
        if let Some(clr) = self.invoke_route() {
            return clr.invoke_with_f64(ptr, instance, value);
        }
        self.in_managed_code(|| unsafe { with_f64(ptr, instance, value) });
        Ok(())
    }

    /// Calls the instance method `ptr` on `instance` with one struct of two `float`s.
    pub(crate) fn call_with_f32x2(&self, ptr: usize, instance: u64, value: [f32; 2]) -> Result<()> {
        #[cfg(feature = "coreclr")]
        if let Some(clr) = self.invoke_route() {
            return clr.invoke_with_f32x2(ptr, instance, value);
        }
        self.in_managed_code(|| unsafe { with_f32x2(ptr, instance, value) });
        Ok(())
    }

    /// Calls the instance method `ptr` on `instance` with one struct of three `float`s.
    pub(crate) fn call_with_f32x3(&self, ptr: usize, instance: u64, value: [f32; 3]) -> Result<()> {
        #[cfg(feature = "coreclr")]
        if let Some(clr) = self.invoke_route() {
            return clr.invoke_with_f32x3(ptr, instance, value);
        }
        self.in_managed_code(|| unsafe { with_f32x3(ptr, instance, value) });
        Ok(())
    }
}

/// A managed struct of two `float`s. C has no way to pass an array by value.
#[repr(C)]
struct F32x2(f32, f32);

/// A managed struct of three `float`s.
#[repr(C)]
#[cfg_attr(windows, allow(dead_code))]
struct F32x3(f32, f32, f32);

// Each direct-call helper below requires `ptr` to be the native entry of a
// method with exactly the stated signature.

unsafe fn get_f32(ptr: usize, instance: u64) -> f32 {
    type F = unsafe extern "C" fn(u64) -> f32;
    unsafe { std::mem::transmute::<usize, F>(ptr)(instance) }
}

unsafe fn get_f32x2(ptr: usize, instance: u64) -> [f32; 2] {
    // SysV: xmm0 holds x and y. Win64: the 8-byte struct comes back in rax.
    type F = unsafe extern "C" fn(u64) -> F32x2;
    let F32x2(x, y) = unsafe { std::mem::transmute::<usize, F>(ptr)(instance) };
    [x, y]
}

#[cfg(not(windows))]
unsafe fn get_f32x3(ptr: usize, instance: u64) -> [f32; 3] {
    // SysV: x and y in xmm0, z in xmm1.
    type F = unsafe extern "C" fn(u64) -> F32x3;
    let F32x3(x, y, z) = unsafe { std::mem::transmute::<usize, F>(ptr)(instance) };
    [x, y, z]
}

#[cfg(windows)]
unsafe fn get_f32x3(ptr: usize, instance: u64) -> [f32; 3] {
    // Win64 returns a 12-byte struct through a hidden buffer, which the
    // managed convention passes after `this`. Spell that out so Rust doesn't
    // put the buffer first, as it would for an `extern "C"` struct return.
    type F = unsafe extern "C" fn(u64, *mut [f32; 3]) -> *mut [f32; 3];
    let mut out = [0.0; 3];
    unsafe { std::mem::transmute::<usize, F>(ptr)(instance, &mut out) };
    out
}

unsafe fn with_f32(ptr: usize, instance: u64, value: f32) {
    type F = unsafe extern "C" fn(u64, f32);
    unsafe { std::mem::transmute::<usize, F>(ptr)(instance, value) }
}

unsafe fn with_f64(ptr: usize, instance: u64, value: f64) {
    type F = unsafe extern "C" fn(u64, f64);
    unsafe { std::mem::transmute::<usize, F>(ptr)(instance, value) }
}

unsafe fn with_f32x2(ptr: usize, instance: u64, [x, y]: [f32; 2]) {
    // SysV: one vector register. Win64: by value in an integer register.
    type F = unsafe extern "C" fn(u64, F32x2);
    unsafe { std::mem::transmute::<usize, F>(ptr)(instance, F32x2(x, y)) }
}

unsafe fn with_f32x3(ptr: usize, instance: u64, [x, y, z]: [f32; 3]) {
    // SysV: two vector registers. Win64: by reference to a caller copy.
    type F = unsafe extern "C" fn(u64, F32x3);
    unsafe { std::mem::transmute::<usize, F>(ptr)(instance, F32x3(x, y, z)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The float/vector helpers call a Rust `extern "C"` stand-in for a managed
    // method, checking that `this` and the value arrive and the result is read
    // from the right registers.
    use std::sync::Mutex;

    const THIS: u64 = 0x1234_5678_9abc;

    // The setter stand-ins record what they were passed here.
    static SEEN: Mutex<Option<(u64, [f64; 3])>> = Mutex::new(None);

    fn take_seen() -> (u64, [f64; 3]) {
        SEEN.lock()
            .unwrap()
            .take()
            .expect("stand-in was not called")
    }

    extern "C" fn fake_get_f32(this: u64) -> f32 {
        assert_eq!(this, THIS);
        1.5
    }

    extern "C" fn fake_get_f32x2(this: u64) -> F32x2 {
        assert_eq!(this, THIS);
        F32x2(1.5, -2.25)
    }

    #[cfg(not(windows))]
    extern "C" fn fake_get_f32x3(this: u64) -> F32x3 {
        assert_eq!(this, THIS);
        F32x3(1.5, -2.25, 3.125)
    }

    #[cfg(windows)]
    extern "C" fn fake_get_f32x3(this: u64, out: *mut [f32; 3]) -> *mut [f32; 3] {
        assert_eq!(this, THIS);
        unsafe { out.write([1.5, -2.25, 3.125]) };
        out
    }

    extern "C" fn fake_with_f32(this: u64, v: f32) {
        *SEEN.lock().unwrap() = Some((this, [v as f64, 0.0, 0.0]));
    }

    extern "C" fn fake_with_f64(this: u64, v: f64) {
        *SEEN.lock().unwrap() = Some((this, [v, 0.0, 0.0]));
    }

    extern "C" fn fake_with_f32x2(this: u64, v: F32x2) {
        *SEEN.lock().unwrap() = Some((this, [v.0 as f64, v.1 as f64, 0.0]));
    }

    extern "C" fn fake_with_f32x3(this: u64, v: F32x3) {
        *SEEN.lock().unwrap() = Some((this, [v.0 as f64, v.1 as f64, v.2 as f64]));
    }

    #[test]
    fn getters_read_float_results() {
        unsafe {
            assert_eq!(get_f32(fake_get_f32 as *const () as usize, THIS), 1.5);
            assert_eq!(
                get_f32x2(fake_get_f32x2 as *const () as usize, THIS),
                [1.5, -2.25]
            );
            assert_eq!(
                get_f32x3(fake_get_f32x3 as *const () as usize, THIS),
                [1.5, -2.25, 3.125]
            );
        }
    }

    #[test]
    fn setters_pass_this_and_value() {
        unsafe {
            with_f32(fake_with_f32 as *const () as usize, THIS, 0.75);
            assert_eq!(take_seen(), (THIS, [0.75, 0.0, 0.0]));
            with_f64(fake_with_f64 as *const () as usize, THIS, -1.0);
            assert_eq!(take_seen(), (THIS, [-1.0, 0.0, 0.0]));
            with_f32x2(fake_with_f32x2 as *const () as usize, THIS, [4.0, 5.5]);
            assert_eq!(take_seen(), (THIS, [4.0, 5.5, 0.0]));
            with_f32x3(
                fake_with_f32x3 as *const () as usize,
                THIS,
                [4.0, 5.5, -6.0],
            );
            assert_eq!(take_seen(), (THIS, [4.0, 5.5, -6.0]));
        }
    }
}
