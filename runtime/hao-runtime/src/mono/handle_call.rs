//! Calls with handles in any argument position, as direct calls.

use super::{backend::copy_string, Mono};
use crate::error::Result;
use crate::handle_call::{
    check_argument_count, HandleCallArgument, HandleCallResultKind, RawHandleCallResult,
};

/// The most arguments a direct call passes: the integer registers of the
/// calling convention with the fewest.
const MAX_ARGUMENTS: usize = 6;

impl Mono {
    /// Calls `method_pointer` with `arguments`, each handle replaced by its
    /// object, and reads the result as `result_kind`, all as one stretch of
    /// managed code (see `gc_region`): the objects' addresses stay on this
    /// thread's stack until the call, where the collector scans them
    /// conservatively and neither moves nor frees what they name. An
    /// exception the method throws is not caught.
    ///
    /// # Safety
    /// `method_pointer` is a compiled method taking those arguments and
    /// returning that kind of result.
    pub(super) unsafe fn call_with_handles(
        &self,
        method_pointer: usize,
        arguments: &[HandleCallArgument<'_>],
        result_kind: HandleCallResultKind,
    ) -> Result<RawHandleCallResult> {
        use crate::backend::RuntimeBackend;

        // Where a float goes depends on the platform's calling convention
        // and, on some, on the arguments before it.
        if arguments.iter().any(|argument| {
            matches!(
                argument,
                HandleCallArgument::Float32(_) | HandleCallArgument::Float64(_)
            )
        }) {
            return Err(self.unsupported("call_with_handles with a floating-point argument"));
        }
        check_argument_count(arguments.len(), MAX_ARGUMENTS)?;
        self.in_managed_code(|| unsafe {
            self.call_with_handles_in_managed_code(method_pointer, arguments, result_kind)
        })
    }

    /// [`call_with_handles`](Self::call_with_handles), on a thread that is
    /// GC-unsafe, for arguments it has checked.
    ///
    /// # Safety
    /// As for [`call_with_handles`](Self::call_with_handles).
    unsafe fn call_with_handles_in_managed_code(
        &self,
        method_pointer: usize,
        arguments: &[HandleCallArgument<'_>],
        result_kind: HandleCallResultKind,
    ) -> Result<RawHandleCallResult> {
        let mut slots = [0u64; MAX_ARGUMENTS];
        for (slot, argument) in slots.iter_mut().zip(arguments) {
            *slot = match *argument {
                HandleCallArgument::Handle(handle) if handle.is_null() => 0,
                HandleCallArgument::Handle(handle) => {
                    (unsafe { (self.api.gchandle_get_target)(handle.as_raw() as u32) }) as u64
                }
                HandleCallArgument::Integer(value) => value,
                HandleCallArgument::Float32(_) | HandleCallArgument::Float64(_) => {
                    unreachable!("floating-point arguments were refused above")
                }
            };
        }
        let slots = &slots[..arguments.len()];
        // SAFETY: by this function's contract the method takes these slots
        // and returns the type each arm reads.
        Ok(unsafe {
            match result_kind {
                HandleCallResultKind::Nothing => {
                    call::<u64>(method_pointer, slots);
                    RawHandleCallResult::Nothing
                }
                HandleCallResultKind::Integer => {
                    RawHandleCallResult::Integer(call(method_pointer, slots))
                }
                HandleCallResultKind::Float32 => {
                    RawHandleCallResult::Float32(call(method_pointer, slots))
                }
                HandleCallResultKind::Float64 => {
                    RawHandleCallResult::Float64(call(method_pointer, slots))
                }
                HandleCallResultKind::String => {
                    RawHandleCallResult::String(copy_string(call(method_pointer, slots))?)
                }
                HandleCallResultKind::Handle => {
                    RawHandleCallResult::Handle(self.object_handle(call(method_pointer, slots)))
                }
            }
        })
    }
}

/// Calls `ptr` with up to six integer arguments, returning an `R` from the
/// register its type is returned in.
///
/// # Safety
/// `ptr` is a function taking `arguments.len()` integer or pointer arguments
/// and returning an `R`, which is `u64`, `f32` or `f64`.
unsafe fn call<R>(ptr: usize, arguments: &[u64]) -> R {
    type F0<R> = unsafe extern "C" fn() -> R;
    type F1<R> = unsafe extern "C" fn(u64) -> R;
    type F2<R> = unsafe extern "C" fn(u64, u64) -> R;
    type F3<R> = unsafe extern "C" fn(u64, u64, u64) -> R;
    type F4<R> = unsafe extern "C" fn(u64, u64, u64, u64) -> R;
    type F5<R> = unsafe extern "C" fn(u64, u64, u64, u64, u64) -> R;
    type F6<R> = unsafe extern "C" fn(u64, u64, u64, u64, u64, u64) -> R;

    unsafe {
        match *arguments {
            [] => std::mem::transmute::<usize, F0<R>>(ptr)(),
            [a] => std::mem::transmute::<usize, F1<R>>(ptr)(a),
            [a, b] => std::mem::transmute::<usize, F2<R>>(ptr)(a, b),
            [a, b, c] => std::mem::transmute::<usize, F3<R>>(ptr)(a, b, c),
            [a, b, c, d] => std::mem::transmute::<usize, F4<R>>(ptr)(a, b, c, d),
            [a, b, c, d, e] => std::mem::transmute::<usize, F5<R>>(ptr)(a, b, c, d, e),
            [a, b, c, d, e, f] => std::mem::transmute::<usize, F6<R>>(ptr)(a, b, c, d, e, f),
            _ => unreachable!("the caller passes at most six arguments"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::call;

    extern "C" fn weigh(a: u64, b: u64, c: u64, d: u64, e: u64, f: u64) -> u64 {
        a + 2 * b + 3 * c + 4 * d + 5 * e + 6 * f
    }

    extern "C" fn half(a: u64, b: u64) -> f32 {
        (a + b) as f32 / 2.0
    }

    extern "C" fn third(a: u64) -> f64 {
        a as f64 / 3.0
    }

    #[test]
    fn a_direct_call_passes_each_integer_and_reads_each_kind_of_result() {
        let weighed: u64 = unsafe { call(weigh as *const () as usize, &[1, 2, 3, 4, 5, 6]) };
        assert_eq!(weighed, 91);
        let halved: f32 = unsafe { call(half as *const () as usize, &[3, 4]) };
        assert_eq!(halved, 3.5);
        let divided: f64 = unsafe { call(third as *const () as usize, &[1]) };
        assert_eq!(divided, 1.0 / 3.0);
    }
}
