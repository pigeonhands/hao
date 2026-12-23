//! Calls into JIT-compiled methods through the loader's invoke helpers.

use super::{
    read_cotask_utf16, CooperativeHelpers, CoreClr, InvokeIntegers, Loader, Thrown, LOADER_ASSEMBLY,
};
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
    ///   uncaught direct call.
    ///
    /// Keying this off the same flag as `Binding`'s `call*` keeps every managed
    /// call on a given thread on one path, so direct and UCO calls never mix —
    /// the mix is what fatal-errors.
    pub fn try_call(&self, ptr: usize, args: &[u64]) -> Result<u64> {
        if !crate::gc_mode::is_cooperative() {
            return self.invoke(ptr, args);
        }
        match self.cooperative.get() {
            Some(helpers) => {
                let helper = unsafe {
                    std::mem::transmute::<usize, InvokeIntegers<u64>>(helpers.invoke_i64)
                };
                call_integers_helper(helper, ptr, args)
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
        match self.cooperative.get() {
            Some(helpers) => {
                let helper = unsafe {
                    std::mem::transmute::<usize, InvokeIntegers<f64>>(helpers.invoke_f64)
                };
                call_integers_helper(helper, ptr, args)
            }
            None => Ok(unsafe { crate::jit::call_native_float(ptr, args) }?),
        }
    }

    /// JIT-compiles and caches the loader's `Coop*` helpers, `FreeHandle`,
    /// `Identity`, `Rethrow`, the object helpers, the pinning helpers and the
    /// runtime's own `Marshal.PtrToStringUni`, so
    /// that [`try_call`](Self::try_call), [`try_call_float`](Self::try_call_float),
    /// [`try_call_void_with_float`](Self::try_call_void_with_float), the
    /// handle and string calls, the operations on a handle's object, pinning
    /// and [`new_string_handle`](Self::new_string_handle) work from a cooperative-mode thread.
    /// Resolution goes through the `[UnmanagedCallersOnly]` loader helpers, so
    /// this MUST be called off such a thread (e.g. at init, like
    /// [`warm_enumerate`](Self::warm_enumerate)). Idempotent.
    pub fn warm_try_call(&self) -> Result<()> {
        if self.cooperative.get().is_none() {
            let entry = |name: &str| -> Result<usize> {
                Ok(self.method_pointer(LOADER_ASSEMBLY, "Hao.Loader", name)? as usize)
            };
            let _ = self.cooperative.set(CooperativeHelpers {
                invoke_i64: entry("CoopInvokeI64")?,
                invoke_f64: entry("CoopInvokeF64")?,
                invoke_handle: entry("CoopInvokeHandle")?,
                invoke_string: entry("CoopInvokeString")?,
                invoke_on_handle: entry("CoopInvokeOnHandle")?,
                invoke_on_handle_returning_handle: entry("CoopInvokeOnHandleReturningHandle")?,
                invoke_on_handle_returning_string: entry("CoopInvokeOnHandleReturningString")?,
                void_with_float: self.cooperative_float_argument_helpers()?,
            });
        }
        self.free_handle_entry()?;
        self.identity_entry()?;
        self.object_helpers()?;
        self.pin_helpers()?;
        // A trimmed framework can lack it, which only costs
        // `new_string_handle`.
        if let Err(error) = self.string_from_utf16() {
            tracing::debug!("no strings can be made in cooperative mode: {error}");
        }
        self.rethrow_entry().map(drop)
    }

    /// Whether everything [`warm_try_call`](Self::warm_try_call) compiles is.
    pub(crate) fn is_warm(&self) -> bool {
        // The last thing `warm_try_call` compiles.
        self.cooperative.get().is_some() && self.rethrow.get().is_some()
    }

    /// The invoke helper for the calling thread's GC mode: the
    /// `[UnmanagedCallersOnly]` one `preemptive` picks, or its cooperative twin,
    /// which has to have been compiled by [`warm_try_call`](Self::warm_try_call).
    fn helper_for_thread<R>(
        &self,
        preemptive: impl FnOnce(&Loader) -> InvokeIntegers<R>,
        cooperative: impl FnOnce(&CooperativeHelpers) -> usize,
    ) -> Result<InvokeIntegers<R>> {
        if !crate::gc_mode::is_cooperative() {
            return Ok(preemptive(self.loader()?));
        }
        let helpers = self.cooperative.get().ok_or_else(|| {
            Error::Other(
                "this call needs Runtime::warm_try_call to have run before the thread \
                 entered cooperative mode"
                    .into(),
            )
        })?;
        Ok(unsafe { std::mem::transmute::<usize, InvokeIntegers<R>>(cooperative(helpers)) })
    }

    /// Calls `ptr`, which returns an object, and returns a `GCHandle` to that
    /// object (0 for `null`), made before the thread leaves managed code.
    pub fn call_returning_handle(&self, ptr: usize, args: &[u64]) -> Result<isize> {
        let helper = self.helper_for_thread(|l| l.invoke_handle, |c| c.invoke_handle)?;
        // Compiled here, so that freeing the handle later needs no lookup.
        if !crate::gc_mode::is_cooperative() {
            self.free_handle_entry()?;
        }
        call_integers_helper(helper, ptr, args)
    }

    /// Calls `ptr`, which returns a string, and returns a copy of it made
    /// before the thread leaves managed code; `None` for `null`.
    pub fn call_returning_string(&self, ptr: usize, args: &[u64]) -> Result<Option<String>> {
        let helper = self.helper_for_thread(|l| l.invoke_string, |c| c.invoke_string)?;
        let copy: usize = call_integers_helper(helper, ptr, args)?;
        Ok((copy != 0).then(|| read_cotask_utf16(copy as *mut _)))
    }

    /// Calls `ptr` with the target of the `GCHandle` `handle` as its first
    /// argument, followed by up to five integer arguments.
    pub fn call_on_handle(&self, ptr: usize, handle: isize, args: &[u64]) -> Result<u64> {
        let slots = handle_then_arguments(handle, args)?;
        let helper = self.helper_for_thread(|l| l.invoke_on_handle, |c| c.invoke_on_handle)?;
        call_integers_helper(helper, ptr, &slots)
    }

    /// As [`call_on_handle`](Self::call_on_handle), for a method returning an
    /// object: returns a `GCHandle` to it as
    /// [`call_returning_handle`](Self::call_returning_handle) does.
    pub fn call_on_handle_returning_handle(
        &self,
        ptr: usize,
        handle: isize,
        args: &[u64],
    ) -> Result<isize> {
        let slots = handle_then_arguments(handle, args)?;
        let helper = self.helper_for_thread(
            |l| l.invoke_on_handle_returning_handle,
            |c| c.invoke_on_handle_returning_handle,
        )?;
        if !crate::gc_mode::is_cooperative() {
            self.free_handle_entry()?;
        }
        call_integers_helper(helper, ptr, &slots)
    }

    /// As [`call_on_handle`](Self::call_on_handle), for a method returning a
    /// string: returns a copy of it as
    /// [`call_returning_string`](Self::call_returning_string) does.
    pub fn call_on_handle_returning_string(
        &self,
        ptr: usize,
        handle: isize,
        args: &[u64],
    ) -> Result<Option<String>> {
        let slots = handle_then_arguments(handle, args)?;
        let helper = self.helper_for_thread(
            |l| l.invoke_on_handle_returning_string,
            |c| c.invoke_on_handle_returning_string,
        )?;
        let copy: usize = call_integers_helper(helper, ptr, &slots)?;
        Ok((copy != 0).then(|| read_cotask_utf16(copy as *mut _)))
    }

    /// Compiles `Hao.Loader::FreeHandle`, so that freeing a handle needs no
    /// lookup.
    pub(super) fn warm_free_handle(&self) -> Result<()> {
        self.free_handle_entry().map(drop)
    }

    /// `Hao.Loader::FreeHandle`'s entry point, compiled on first use.
    fn free_handle_entry(&self) -> Result<usize> {
        if let Some(&entry) = self.free_handle.get() {
            return Ok(entry);
        }
        let entry = self.method_pointer(LOADER_ASSEMBLY, "Hao.Loader", "FreeHandle")? as usize;
        Ok(*self.free_handle.get_or_init(|| entry))
    }

    /// Frees a `GCHandle` from [`call_returning_handle`](Self::call_returning_handle).
    pub fn free_handle(&self, handle: isize) -> Result<()> {
        let entry = self.free_handle_entry()?;
        self.try_call(entry, &[handle as u64]).map(drop)
    }

    /// `Hao.Loader::Identity`'s entry point, compiled on first use.
    fn identity_entry(&self) -> Result<usize> {
        if let Some(&entry) = self.identity.get() {
            return Ok(entry);
        }
        let entry = self.method_pointer(LOADER_ASSEMBLY, "Hao.Loader", "Identity")? as usize;
        Ok(*self.identity.get_or_init(|| entry))
    }

    /// A new `GCHandle` to the object at `object_address`, which the caller
    /// keeps valid until the call is inside managed code.
    pub fn handle_from_object_address(&self, object_address: usize) -> Result<isize> {
        let identity = self.identity_entry()?;
        self.call_returning_handle(identity, &[object_address as u64])
    }

    /// The address of the target of the `GCHandle` `handle`, read inside
    /// managed code.
    pub fn handle_target_address(&self, handle: isize) -> Result<usize> {
        let identity = self.identity_entry()?;
        Ok(self.call_on_handle(identity, handle, &[])? as usize)
    }

    /// A second `GCHandle` to the target of the `GCHandle` `handle`, made
    /// inside managed code.
    pub fn clone_handle(&self, handle: isize) -> Result<isize> {
        let identity = self.identity_entry()?;
        self.call_on_handle_returning_handle(identity, handle, &[])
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
        call_integers_helper(select(self.loader()?), ptr, args)
    }
}

/// Calls `ptr` with up to six integer slots through `helper`, returning what
/// it wrote.
fn call_integers_helper<R: Default>(
    helper: InvokeIntegers<R>,
    ptr: usize,
    args: &[u64],
) -> Result<R> {
    let [a, b, c, d, e, f] = invoke_slots(args)?;
    let mut result = R::default();
    let mut thrown = std::ptr::null_mut();
    check_invoke(
        unsafe { helper(ptr, a, b, c, d, e, f, &mut result, &mut thrown) },
        thrown,
    )?;
    Ok(result)
}

/// The outcome of an `Invoke*` helper: its status is 0, or the `HResult` of the
/// managed exception the call threw, which `thrown` then describes (and which
/// is freed here).
pub(super) fn check_invoke(status: i32, thrown: Thrown) -> Result<()> {
    if status == 0 {
        return Ok(());
    }
    let (type_name, message) = describe_thrown(status, thrown);
    Err(Error::Managed { type_name, message })
}

/// The type name and message of the exception an `Invoke*` helper caught:
/// read from the description at `thrown`, which is freed here, or made from
/// the `HResult` in `status` when the helper could not describe it.
pub(super) fn describe_thrown(status: i32, thrown: Thrown) -> (String, String) {
    if thrown.is_null() {
        return (String::new(), format!("HResult {:#010x}", status as u32));
    }
    let description = read_cotask_utf16(thrown);
    let (type_name, message) = description
        .split_once('\n')
        .unwrap_or((description.as_str(), ""));
    (type_name.to_owned(), message.to_owned())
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

/// The argument slots of a call on a `GCHandle`'s target: the handle, then up
/// to five `args`.
fn handle_then_arguments(handle: isize, args: &[u64]) -> Result<Vec<u64>> {
    if args.len() > 5 {
        return Err(Error::TooManyArguments {
            given: args.len(),
            max: 5,
        });
    }
    let mut slots = vec![handle as u64];
    slots.extend_from_slice(args);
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
