//! Calls to `void` methods taking integer arguments and then one `float` or
//! `double`, through the loader's `InvokeVoid{F32,F64}After<n>` helpers.
//!
//! Where a floating-point argument goes can depend on how many arguments come
//! before it, so there is one helper per integer count, each calling the
//! method with exactly its own signature. The `[UnmanagedCallersOnly]` ones
//! are resolved on first use; their cooperative twins are compiled together by
//! [`CoreClr::warm_try_call`].

use std::sync::OnceLock;

use super::{invoke::check_invoke, CoreClr, Thrown, LOADER_ASSEMBLY};
use crate::coreclr::loader::{
    float_argument_helper_name, FloatArgument, MAX_INTEGERS_BEFORE_FLOAT,
};
use crate::error::{Error, Result};

/// One entry per integer count, from none to the most a helper passes.
const INTEGER_COUNTS: usize = MAX_INTEGERS_BEFORE_FLOAT + 1;

/// The `[UnmanagedCallersOnly]` helpers resolved so far, by
/// [`FloatArgument`] and then by integer count.
pub(super) type PreemptiveFloatArgumentHelpers = [[OnceLock<usize>; INTEGER_COUNTS]; 2];

/// The JIT entry points of every cooperative twin, by [`FloatArgument`] and
/// then by integer count.
pub(super) type CooperativeFloatArgumentHelpers = [[usize; INTEGER_COUNTS]; 2];

/// A Rust type passed as the trailing floating-point argument.
pub(crate) trait FloatValue: Copy {
    /// The managed type the value is passed as.
    const ARGUMENT: FloatArgument;
}

impl FloatValue for f32 {
    const ARGUMENT: FloatArgument = FloatArgument::F32;
}

impl FloatValue for f64 {
    const ARGUMENT: FloatArgument = FloatArgument::F64;
}

impl CoreClr {
    /// Calls the `void` method at `ptr` with `integer_args` (up to six integer
    /// or pointer arguments) followed by `value`, catching a managed exception
    /// as [`Error::Managed`]. Routed like [`try_call`](Self::try_call): the
    /// `[UnmanagedCallersOnly]` helper on a preemptive thread, its cooperative
    /// twin on a cooperative one, and an uncaught direct call on a cooperative
    /// thread when [`warm_try_call`](Self::warm_try_call) hasn't run.
    pub fn try_call_void_with_float<V: FloatValue>(
        &self,
        ptr: usize,
        integer_args: &[u64],
        value: V,
    ) -> Result<()> {
        crate::calls::float_argument_call::check_integer_count(integer_args)?;
        let float = V::ARGUMENT as usize;
        if !crate::gc_mode::is_cooperative() {
            let helper = self.float_argument_helper(V::ARGUMENT, integer_args.len())?;
            return call_float_argument_helper(helper, ptr, integer_args, value);
        }
        match self.cooperative.get() {
            Some(helpers) => {
                let helper = helpers.void_with_float[float][integer_args.len()];
                call_float_argument_helper(helper, ptr, integer_args, value)
            }
            None => {
                // SAFETY: the caller of `Runtime::try_call_void_*` guarantees
                // `ptr` takes these integers and then a `V`.
                unsafe {
                    crate::calls::float_argument_call::call_directly(ptr, integer_args, value)
                }
            }
        }
    }

    /// The `[UnmanagedCallersOnly]` helper for `integer_count` integers and
    /// then a `float`, resolved on first use.
    fn float_argument_helper(&self, float: FloatArgument, integer_count: usize) -> Result<usize> {
        let cell = &self.float_argument_helpers[float as usize][integer_count];
        if let Some(&entry) = cell.get() {
            return Ok(entry);
        }
        // Loads the assembly the helper is in.
        self.loader()?;
        let name = float_argument_helper_name(float, integer_count);
        let entry = self.function_pointer(LOADER_ASSEMBLY, "Hao.Loader", &name)? as usize;
        Ok(*cell.get_or_init(|| entry))
    }

    /// JIT-compiles every cooperative twin. Must run off a cooperative-mode
    /// thread, like the rest of [`warm_try_call`](Self::warm_try_call).
    pub(super) fn cooperative_float_argument_helpers(
        &self,
    ) -> Result<CooperativeFloatArgumentHelpers> {
        let mut entries = [[0; INTEGER_COUNTS]; 2];
        for float in [FloatArgument::F32, FloatArgument::F64] {
            for (integer_count, entry) in entries[float as usize].iter_mut().enumerate() {
                let name = format!("Coop{}", float_argument_helper_name(float, integer_count));
                *entry = self.method_pointer(LOADER_ASSEMBLY, "Hao.Loader", &name)? as usize;
            }
        }
        Ok(entries)
    }
}

/// Calls `ptr` through `helper`, the entry point of the
/// `InvokeVoid{F32,F64}After<n>` helper (or its twin) for `integer_args.len()`
/// integers and a `V`.
fn call_float_argument_helper<V: FloatValue>(
    helper: usize,
    ptr: usize,
    integer_args: &[u64],
    value: V,
) -> Result<()> {
    type H0<V> = unsafe extern "system" fn(usize, V, *mut Thrown) -> i32;
    type H1<V> = unsafe extern "system" fn(usize, u64, V, *mut Thrown) -> i32;
    type H2<V> = unsafe extern "system" fn(usize, u64, u64, V, *mut Thrown) -> i32;
    type H3<V> = unsafe extern "system" fn(usize, u64, u64, u64, V, *mut Thrown) -> i32;
    type H4<V> = unsafe extern "system" fn(usize, u64, u64, u64, u64, V, *mut Thrown) -> i32;
    type H5<V> = unsafe extern "system" fn(usize, u64, u64, u64, u64, u64, V, *mut Thrown) -> i32;
    type H6<V> =
        unsafe extern "system" fn(usize, u64, u64, u64, u64, u64, u64, V, *mut Thrown) -> i32;

    let mut thrown: Thrown = std::ptr::null_mut();
    let out = &mut thrown;
    // SAFETY: `helper` is the loader helper generated for exactly this many
    // integers and this float type, so the pointer type in each arm is its
    // signature; `out` is valid for the write the helper makes on a throw.
    let status = unsafe {
        match *integer_args {
            [] => std::mem::transmute::<usize, H0<V>>(helper)(ptr, value, out),
            [a] => std::mem::transmute::<usize, H1<V>>(helper)(ptr, a, value, out),
            [a, b] => std::mem::transmute::<usize, H2<V>>(helper)(ptr, a, b, value, out),
            [a, b, c] => std::mem::transmute::<usize, H3<V>>(helper)(ptr, a, b, c, value, out),
            [a, b, c, d] => {
                std::mem::transmute::<usize, H4<V>>(helper)(ptr, a, b, c, d, value, out)
            }
            [a, b, c, d, e] => {
                std::mem::transmute::<usize, H5<V>>(helper)(ptr, a, b, c, d, e, value, out)
            }
            [a, b, c, d, e, f] => {
                std::mem::transmute::<usize, H6<V>>(helper)(ptr, a, b, c, d, e, f, value, out)
            }
            _ => {
                return Err(Error::TooManyArguments {
                    given: integer_args.len(),
                    max: MAX_INTEGERS_BEFORE_FLOAT,
                })
            }
        }
    };
    check_invoke(status, thrown)
}
