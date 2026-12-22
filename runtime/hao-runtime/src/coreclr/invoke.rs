//! Calls into JIT-compiled methods through the loader's invoke helpers.

use super::{read_cotask_utf16, CoreClr, InvokeIntegers, Loader, Thrown, LOADER_ASSEMBLY};
use crate::error::{Error, Result};
use crate::math::{Vector2, Vector3};

impl CoreClr {
    /// Calls the managed method at `ptr` with up to six integer arguments
    /// through the loader's `InvokeI64` helper, which enters managed code with a
    /// proper GC transition (attaching an unknown thread) and catches a managed
    /// exception as [`Error::Managed`]. Must not run on a thread already in
    /// cooperative mode (inside managed code).
    pub fn invoke(&self, ptr: usize, args: &[u64]) -> Result<u64> {
        self.invoke_integers(|loader| loader.invoke_i64, ptr, args)
    }

    /// Like [`invoke`](Self::invoke) but returns `f64` for floating-point
    /// return values.
    pub fn invoke_float(&self, ptr: usize, args: &[u64]) -> Result<f64> {
        self.invoke_integers(|loader| loader.invoke_f64, ptr, args)
    }

    /// Calls `ptr` with up to six integer/pointer args, catching any managed
    /// exception the call throws and returning it as [`Error::Managed`] instead
    /// of letting it unwind into native code and abort the process. The invoke
    /// path is chosen by the calling thread's GC mode (the
    /// [`is_cooperative`](crate::gc_mode::is_cooperative) flag):
    ///
    /// - **Preemptive** (the common case: a native thread, or a per-frame pump
    ///   reached through a P/Invoke): go through the `[UnmanagedCallersOnly]`
    ///   [`invoke`](Self::invoke) helper, which makes the GC transition, catches
    ///   the exception, and leaves the thread preemptive on return. Crucially it
    ///   does **not** poison the thread into cooperative mode — a direct call
    ///   would, and then a later UCO call on the same thread (e.g. a
    ///   [`Binding`](crate::Binding)) would fatal-error ("cannot call an
    ///   UnmanagedCallersOnly method from managed code").
    /// - **Cooperative** (already inside managed code, e.g. a hao hook callback):
    ///   the UCO helper cannot be re-entered, so go direct through the
    ///   `CoopInvokeI64` twin, whose managed `try`/`catch` still turns a throw
    ///   into the error. Warm it first with
    ///   [`warm_try_call`](Self::warm_try_call); unwarmed, it falls back to an
    ///   uncaught direct call (the legacy behaviour).
    ///
    /// Keying this off the same flag as `Binding`'s `call*` keeps every managed
    /// call on a given thread on one path, so direct and UCO calls never mix —
    /// the mix is what fatal-errors.
    pub fn try_call(&self, ptr: usize, args: &[u64]) -> Result<u64> {
        if !crate::gc_mode::is_cooperative() {
            return self.invoke(ptr, args);
        }
        match self.coop_invoke_i64.get() {
            Some(&entry) => {
                let helper = unsafe { std::mem::transmute::<usize, InvokeIntegers<u64>>(entry) };
                let [a, b, c, d, e, f] = invoke_slots(args)?;
                let mut result = 0u64;
                let mut thrown = std::ptr::null_mut();
                check_invoke(
                    unsafe { helper(ptr, a, b, c, d, e, f, &mut result, &mut thrown) },
                    thrown,
                )?;
                Ok(result)
            }
            None => Ok(unsafe { crate::jit::call_native(ptr, args) }?),
        }
    }

    /// As [`try_call`](Self::try_call), for a `double` return (`invoke_float`
    /// when preemptive, the `CoopInvokeF64` twin when cooperative).
    pub fn try_call_float(&self, ptr: usize, args: &[u64]) -> Result<f64> {
        if !crate::gc_mode::is_cooperative() {
            return self.invoke_float(ptr, args);
        }
        match self.coop_invoke_f64.get() {
            Some(&entry) => {
                let helper = unsafe { std::mem::transmute::<usize, InvokeIntegers<f64>>(entry) };
                let [a, b, c, d, e, f] = invoke_slots(args)?;
                let mut result = 0f64;
                let mut thrown = std::ptr::null_mut();
                check_invoke(
                    unsafe { helper(ptr, a, b, c, d, e, f, &mut result, &mut thrown) },
                    thrown,
                )?;
                Ok(result)
            }
            None => Ok(unsafe { crate::jit::call_native_float(ptr, args) }?),
        }
    }

    /// JIT-compiles and caches the `CoopInvoke{I64,F64}` helpers so
    /// [`try_call`](Self::try_call)/[`try_call_float`](Self::try_call_float) can
    /// use them from a cooperative-mode thread. Resolution goes through the
    /// `[UnmanagedCallersOnly]` loader helpers, so this MUST be called off such a
    /// thread (e.g. at init, like [`warm_enumerate`](Self::warm_enumerate)).
    /// Idempotent.
    pub fn warm_try_call(&self) -> Result<()> {
        if self.coop_invoke_i64.get().is_none() {
            let ptr = self.method_pointer(LOADER_ASSEMBLY, "Hao.Loader", "CoopInvokeI64")? as usize;
            let _ = self.coop_invoke_i64.set(ptr);
        }
        if self.coop_invoke_f64.get().is_none() {
            let ptr = self.method_pointer(LOADER_ASSEMBLY, "Hao.Loader", "CoopInvokeF64")? as usize;
            let _ = self.coop_invoke_f64.set(ptr);
        }
        Ok(())
    }

    /// As [`invoke`](Self::invoke), for a method returning `float`.
    pub fn invoke_f32(&self, ptr: usize, args: &[u64]) -> Result<f32> {
        self.invoke_integers(|loader| loader.invoke_f32, ptr, args)
    }

    /// As [`invoke`](Self::invoke), for a method returning a 4×`float` struct.
    pub fn invoke_f32x4(&self, ptr: usize, args: &[u64]) -> Result<[f32; 4]> {
        self.invoke_integers(|loader| loader.invoke_f32x4, ptr, args)
    }

    /// Calls the parameterless instance method at `ptr` on `this`, returning a
    /// `Vector2`.
    pub fn invoke_vector2(&self, ptr: usize, this: u64) -> Result<Vector2> {
        let helper = self.loader()?.invoke_f32x2;
        let mut result = Vector2::default();
        let mut thrown = std::ptr::null_mut();
        check_invoke(
            unsafe { helper(ptr, this, &mut result, &mut thrown) },
            thrown,
        )?;
        Ok(result)
    }

    /// Calls the parameterless instance method at `ptr` on `this`, returning a
    /// `Vector3`.
    pub fn invoke_vector3(&self, ptr: usize, this: u64) -> Result<Vector3> {
        let helper = self.loader()?.invoke_f32x3;
        let mut result = Vector3::default();
        let mut thrown = std::ptr::null_mut();
        check_invoke(
            unsafe { helper(ptr, this, &mut result, &mut thrown) },
            thrown,
        )?;
        Ok(result)
    }

    /// Calls the instance method at `ptr` on `this` with one `float`.
    pub fn invoke_with_f32(&self, ptr: usize, this: u64, value: f32) -> Result<()> {
        let helper = self.loader()?.invoke_with_f32;
        let mut thrown = std::ptr::null_mut();
        check_invoke(unsafe { helper(ptr, this, value, &mut thrown) }, thrown)
    }

    /// Calls the instance method at `ptr` on `this` with one `double`.
    pub fn invoke_with_f64(&self, ptr: usize, this: u64, value: f64) -> Result<()> {
        let helper = self.loader()?.invoke_with_f64;
        let mut thrown = std::ptr::null_mut();
        check_invoke(unsafe { helper(ptr, this, value, &mut thrown) }, thrown)
    }

    /// Calls the instance method at `ptr` on `this` with one `Vector2`.
    pub fn invoke_with_vector2(&self, ptr: usize, this: u64, value: Vector2) -> Result<()> {
        let helper = self.loader()?.invoke_with_f32x2;
        let mut thrown = std::ptr::null_mut();
        check_invoke(unsafe { helper(ptr, this, &value, &mut thrown) }, thrown)
    }

    /// Calls the instance method at `ptr` on `this` with one `Vector3`.
    pub fn invoke_with_vector3(&self, ptr: usize, this: u64, value: Vector3) -> Result<()> {
        let helper = self.loader()?.invoke_with_f32x3;
        let mut thrown = std::ptr::null_mut();
        check_invoke(unsafe { helper(ptr, this, &value, &mut thrown) }, thrown)
    }

    /// Calls `ptr` with up to six integer slots through the integer-argument
    /// helper `select` picks, returning what it wrote.
    fn invoke_integers<R: Default>(
        &self,
        select: impl FnOnce(&Loader) -> InvokeIntegers<R>,
        ptr: usize,
        args: &[u64],
    ) -> Result<R> {
        let [a, b, c, d, e, f] = invoke_slots(args)?;
        let helper = select(self.loader()?);
        let mut result = R::default();
        let mut thrown = std::ptr::null_mut();
        check_invoke(
            unsafe { helper(ptr, a, b, c, d, e, f, &mut result, &mut thrown) },
            thrown,
        )?;
        Ok(result)
    }
}

/// The outcome of an `Invoke*` helper: its status is 0, or the `HResult` of the
/// managed exception the call threw, which `thrown` then describes (and which
/// is freed here).
fn check_invoke(status: i32, thrown: Thrown) -> Result<()> {
    if status == 0 {
        return Ok(());
    }
    if thrown.is_null() {
        return Err(Error::Managed {
            type_name: String::new(),
            message: format!("HResult {:#010x}", status as u32),
        });
    }
    Err(Error::managed_from_description(&read_cotask_utf16(thrown)))
}

/// The six argument slots of the `Hao.Loader` invoke helpers: `args`, padded
/// with zeros. More than six is [`Error::TooManyArguments`] rather than a call
/// with the extra arguments silently dropped.
fn invoke_slots(args: &[u64]) -> Result<[u64; 6]> {
    if args.len() > 6 {
        return Err(Error::TooManyArguments {
            given: args.len(),
            max: 6,
        });
    }
    let mut slots = [0; 6];
    slots[..args.len()].copy_from_slice(args);
    Ok(slots)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invoke_slots_pad_and_reject_extra_arguments() {
        assert_eq!(invoke_slots(&[1, 2]).unwrap(), [1, 2, 0, 0, 0, 0]);
        assert_eq!(invoke_slots(&[1; 6]).unwrap(), [1; 6]);
        assert!(matches!(
            invoke_slots(&[1; 7]),
            Err(Error::TooManyArguments { given: 7, max: 6 })
        ));
    }
}
