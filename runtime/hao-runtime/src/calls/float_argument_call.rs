//! Calls to `void` methods taking integer arguments followed by one `float`
//! or `double`, with a managed exception reported as an error.
//!
//! Routed like [`Runtime::try_call_integers`]: on CoreCLR by the calling
//! thread's GC mode (see [`crate::gc_mode`]), through a managed `try`/`catch`
//! wrapper made for the method's exact signature; on Mono by a direct call.

use crate::{Error, Result, Runtime};

/// The most integer or pointer arguments that can come before the float.
const MAX_INTEGER_ARGUMENTS: usize = 6;

impl Runtime {
    /// Calls the `void` method at `ptr` with `integer_args` (up to six integer
    /// or pointer arguments, `this` first for an instance method) followed by
    /// one `float`, reporting a managed exception the call throws as
    /// [`Error::Managed`] on either kind of thread. More than six integer
    /// arguments is [`Error::TooManyArguments`], without calling.
    ///
    /// The route is that of [`try_call_integers`](Self::try_call_integers): on
    /// CoreCLR a thread outside managed code goes through an
    /// `[UnmanagedCallersOnly]` helper, and a thread marked cooperative calls
    /// that helper's managed twin directly. The twin has to be compiled
    /// beforehand with [`warm_try_call`](Self::warm_try_call), off the
    /// cooperative thread; without it the cooperative route is a plain direct
    /// call and an exception unwinds into the caller. Mono always calls
    /// directly.
    ///
    /// # Safety
    /// `ptr` is a native-callable managed method returning nothing and taking
    /// `integer_args.len()` integer or pointer arguments and then one `float`
    /// (`System.Single`), and `integer_args` are valid for it (object
    /// arguments live objects of the right type).
    pub unsafe fn try_call_void_f32(
        &self,
        ptr: usize,
        integer_args: &[u64],
        value: f32,
    ) -> Result<()> {
        #[cfg(feature = "coreclr")]
        if let Some(clr) = self.0.as_coreclr() {
            return clr.try_call_void_with_float(ptr, integer_args, value);
        }
        // SAFETY: the caller guarantees `ptr` has this signature.
        self.in_managed_code(|| unsafe { call_directly(ptr, integer_args, value) })
    }

    /// As [`try_call_void_f32`](Self::try_call_void_f32), for a trailing
    /// `double`.
    ///
    /// # Safety
    /// As for [`try_call_void_f32`](Self::try_call_void_f32), for a method
    /// whose last argument is a `double` (`System.Double`).
    pub unsafe fn try_call_void_f64(
        &self,
        ptr: usize,
        integer_args: &[u64],
        value: f64,
    ) -> Result<()> {
        #[cfg(feature = "coreclr")]
        if let Some(clr) = self.0.as_coreclr() {
            return clr.try_call_void_with_float(ptr, integer_args, value);
        }
        // SAFETY: the caller guarantees `ptr` has this signature.
        self.in_managed_code(|| unsafe { call_directly(ptr, integer_args, value) })
    }
}

/// [`Error::TooManyArguments`] for more integer arguments than a call passes
/// before the float.
pub(crate) fn check_integer_count(integer_args: &[u64]) -> Result<()> {
    if integer_args.len() > MAX_INTEGER_ARGUMENTS {
        return Err(Error::TooManyArguments {
            given: integer_args.len(),
            max: MAX_INTEGER_ARGUMENTS,
        });
    }
    Ok(())
}

/// Calls `ptr` with `integer_args` and then `value`, through a function
/// pointer typed with exactly those arguments, so each lands where the
/// platform's calling convention puts it.
///
/// # Safety
/// `ptr` is the native entry of a method returning nothing and taking
/// `integer_args.len()` integer or pointer arguments and then a `V`, and
/// `integer_args` are valid for it. `V` is `f32` or `f64`.
pub(crate) unsafe fn call_directly<V: Copy>(
    ptr: usize,
    integer_args: &[u64],
    value: V,
) -> Result<()> {
    type F0<V> = unsafe extern "C" fn(V);
    type F1<V> = unsafe extern "C" fn(u64, V);
    type F2<V> = unsafe extern "C" fn(u64, u64, V);
    type F3<V> = unsafe extern "C" fn(u64, u64, u64, V);
    type F4<V> = unsafe extern "C" fn(u64, u64, u64, u64, V);
    type F5<V> = unsafe extern "C" fn(u64, u64, u64, u64, u64, V);
    type F6<V> = unsafe extern "C" fn(u64, u64, u64, u64, u64, u64, V);

    check_integer_count(integer_args)?;
    // SAFETY: by this function's contract `ptr` has the signature of the arm
    // matching the number of integer arguments.
    unsafe {
        match *integer_args {
            [] => std::mem::transmute::<usize, F0<V>>(ptr)(value),
            [a] => std::mem::transmute::<usize, F1<V>>(ptr)(a, value),
            [a, b] => std::mem::transmute::<usize, F2<V>>(ptr)(a, b, value),
            [a, b, c] => std::mem::transmute::<usize, F3<V>>(ptr)(a, b, c, value),
            [a, b, c, d] => std::mem::transmute::<usize, F4<V>>(ptr)(a, b, c, d, value),
            [a, b, c, d, e] => std::mem::transmute::<usize, F5<V>>(ptr)(a, b, c, d, e, value),
            [a, b, c, d, e, f] => std::mem::transmute::<usize, F6<V>>(ptr)(a, b, c, d, e, f, value),
            _ => unreachable!("the integer count was checked above"),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::Mutex;

    // The stand-ins for managed methods record what they were passed here.
    static SEEN: Mutex<Option<(Vec<u64>, f64)>> = Mutex::new(None);

    fn take_seen() -> (Vec<u64>, f64) {
        SEEN.lock()
            .unwrap()
            .take()
            .expect("stand-in was not called")
    }

    extern "C" fn only_f32(value: f32) {
        *SEEN.lock().unwrap() = Some((vec![], value as f64));
    }

    extern "C" fn this_then_f32(this: u64, value: f32) {
        *SEEN.lock().unwrap() = Some((vec![this], value as f64));
    }

    extern "C" fn six_then_f32(a: u64, b: u64, c: u64, d: u64, e: u64, f: u64, value: f32) {
        *SEEN.lock().unwrap() = Some((vec![a, b, c, d, e, f], value as f64));
    }

    extern "C" fn three_then_f64(a: u64, b: u64, c: u64, value: f64) {
        *SEEN.lock().unwrap() = Some((vec![a, b, c], value));
    }

    #[test]
    fn a_direct_call_passes_the_integers_and_the_float() {
        // One test, so the calls sharing `SEEN` run in order.
        unsafe {
            call_directly(only_f32 as *const () as usize, &[], 0.75f32).unwrap();
            assert_eq!(take_seen(), (vec![], 0.75));
            call_directly(this_then_f32 as *const () as usize, &[0x1234], -2.5f32).unwrap();
            assert_eq!(take_seen(), (vec![0x1234], -2.5));
            call_directly(
                six_then_f32 as *const () as usize,
                &[1, 2, 3, 4, 5, 6],
                8.125f32,
            )
            .unwrap();
            assert_eq!(take_seen(), (vec![1, 2, 3, 4, 5, 6], 8.125));
            call_directly(three_then_f64 as *const () as usize, &[7, 8, 9], 0.1f64).unwrap();
            assert_eq!(take_seen(), (vec![7, 8, 9], 0.1));
        }
    }

    #[test]
    fn more_than_six_integers_are_refused_without_calling() {
        // The pointer is never called: the count is checked first.
        let result = unsafe { call_directly(usize::MAX, &[0; 7], 1.0f32) };
        assert!(matches!(
            result,
            Err(Error::TooManyArguments { given: 7, max: 6 })
        ));
    }
}
