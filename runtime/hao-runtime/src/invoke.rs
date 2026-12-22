//! Reflective calls through the runtime's own invoke path
//! (`mono_runtime_invoke` on Mono), as opposed to calling a JIT-compiled
//! native pointer directly.
//!
//! A direct native call has to place every argument the way the platform ABI
//! wants it, which is fiddly for by-value structs (a 16-byte `Rect` travels in
//! two vector registers on SysV but by reference on Win64) and for shared
//! generic code (which wants a hidden generic-context argument). The invoke
//! path takes each argument by address and boxes the return value, so none of
//! that leaks to the caller, and a managed exception comes back as
//! [`Error::Managed`](crate::Error::Managed) instead of unwinding through
//! native frames. It is slower than a native call, so use it for occasional
//! calls (loading assets, reading textures), not per-frame hot paths.
//!
//! Resolve a [`MethodHandle`] with [`Runtime::method_handle`](crate::Runtime::method_handle)
//! or [`Runtime::object_method`](crate::Runtime::object_method), then call
//! [`Runtime::invoke_method`](crate::Runtime::invoke_method).

/// A resolved managed method (a `MonoMethod*` on Mono), held by address.
/// Unlike a native code pointer it names the method itself, so the runtime can
/// marshal its arguments and catch its exceptions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MethodHandle(usize);

impl MethodHandle {
    /// A handle the runtime itself returned.
    pub(crate) fn new(address: usize) -> Self {
        Self(address)
    }

    /// Wraps a method's address as the runtime knows it (a `MonoMethod*`).
    ///
    /// ```
    /// use hao_runtime::MethodHandle;
    ///
    /// # let address_from_the_runtime = 0x1000;
    /// // SAFETY: (here) an address `Runtime::method_handle` handed out earlier.
    /// let handle = unsafe { MethodHandle::from_raw(address_from_the_runtime) };
    /// assert_eq!(handle.as_raw(), address_from_the_runtime);
    /// ```
    ///
    /// # Safety
    /// `address` is a method of the running runtime, and stays one for as long
    /// as the handle is used.
    pub unsafe fn from_raw(address: usize) -> Self {
        Self(address)
    }

    /// The method's address as the runtime knows it.
    pub fn as_raw(self) -> usize {
        self.0
    }
}

/// One argument to [`Runtime::invoke_method`](crate::Runtime::invoke_method).
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub enum InvokeArg<'a> {
    /// An `int` (or an `int`-backed enum such as `RoR2.ItemIndex`).
    I32(i32),
    /// A `bool`.
    Bool(bool),
    /// A `float`.
    F32(f32),
    /// A reference-type argument: the object's address (0 is `null`).
    Object(usize),
    /// A value-type argument (a struct such as `UnityEngine.Rect`), as its raw
    /// field bytes in declaration layout.
    Value(&'a [u8]),
}

/// Packs `args` into the `void*[]` that `mono_runtime_invoke` expects: a value
/// type (scalars included) is passed by the address of its data, a reference
/// type as the object pointer itself. `slots` owns the scalar storage the
/// returned pointers point into, so it must outlive the call.
#[cfg_attr(not(feature = "mono"), allow(dead_code))]
pub(crate) fn pack_args(
    args: &[InvokeArg<'_>],
    slots: &mut Vec<u64>,
) -> Vec<*mut std::ffi::c_void> {
    // Fill every scalar slot first, then take addresses, so no pointer into
    // `slots` is held across a push.
    *slots = args
        .iter()
        .map(|arg| match *arg {
            InvokeArg::I32(v) => (v as u32) as u64,
            InvokeArg::Bool(v) => v as u64,
            InvokeArg::F32(v) => v.to_bits() as u64,
            InvokeArg::Object(_) | InvokeArg::Value(_) => 0,
        })
        .collect();
    // The low bytes of a slot hold the value, which is what a little-endian
    // reader of an `int`/`bool`/`float` sees.
    let base = slots.as_mut_ptr();
    args.iter()
        .enumerate()
        .map(|(i, arg)| match *arg {
            InvokeArg::Object(addr) => addr as *mut std::ffi::c_void,
            InvokeArg::Value(bytes) => bytes.as_ptr() as *mut std::ffi::c_void,
            _ => unsafe { base.add(i) }.cast(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scalars_are_passed_by_address_objects_by_value() {
        let rect = [0u8; 16];
        let args = [
            InvokeArg::I32(-2),
            InvokeArg::Bool(true),
            InvokeArg::F32(1.5),
            InvokeArg::Object(0x1234),
            InvokeArg::Value(&rect),
        ];
        let mut slots = Vec::new();
        let ptrs = pack_args(&args, &mut slots);
        unsafe {
            assert_eq!(*(ptrs[0] as *const i32), -2);
            assert_eq!(*(ptrs[1] as *const u8), 1);
            assert_eq!(*(ptrs[2] as *const f32), 1.5);
        }
        assert_eq!(ptrs[3] as usize, 0x1234);
        assert_eq!(ptrs[4] as usize, rect.as_ptr() as usize);
    }
}
