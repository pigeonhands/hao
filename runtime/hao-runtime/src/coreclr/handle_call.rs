//! Calls with handles in any argument position, through a helper generated
//! for each shape of call (see [`crate::coreclr::loader::handle_call_helper`]).

use std::{
    collections::HashMap,
    sync::{Mutex, PoisonError},
};

use super::{
    invoke::{check_invoke, describe_thrown},
    read_cotask_utf16, CoreClr, Thrown,
};
use crate::caught_exception::{RawCaughtException, RawHandleCallOutcome};
use crate::coreclr::loader::handle_call_helper::{
    assembly, assembly_name, COOPERATIVE_HELPER, HELPER_TYPE, PREEMPTIVE_HELPER,
};
use crate::error::{Error, Result};
use crate::handle_call::{
    HandleCallArgument, HandleCallArgumentKind, HandleCallResultKind, RawHandleCallResult,
    MAX_HANDLE_CALL_ARGUMENTS,
};

/// A helper for a shape that returns something: `target`, the argument
/// slots, where to write the result, where to describe an exception, and
/// where to write a `GCHandle` to that exception (null to keep none).
type HelperWithResult =
    unsafe extern "system" fn(usize, *const u64, *mut u64, *mut Thrown, *mut isize) -> i32;
/// A helper for a shape that returns nothing.
type HelperWithoutResult =
    unsafe extern "system" fn(usize, *const u64, *mut Thrown, *mut isize) -> i32;

/// What a helper left behind: its status, the description of what it caught,
/// and the 8 bytes it wrote for the result.
struct HelperReturn {
    status: i32,
    thrown: Thrown,
    result: u64,
}

/// The argument kinds and the result kind one helper was generated for.
type Shape = (Vec<HandleCallArgumentKind>, HandleCallResultKind);

/// The two entry points of one shape's helper.
#[derive(Clone, Copy)]
struct ShapeHelpers {
    /// The `[UnmanagedCallersOnly]` one.
    preemptive: usize,
    /// The JIT entry of its managed twin.
    cooperative: usize,
}

/// The helpers generated so far.
#[derive(Default)]
pub(super) struct HandleCallHelpers {
    /// Locked only to look a shape up or add one, never across a call into
    /// the runtime: a cooperative-mode thread waiting here would keep a
    /// collection another thread's call started from ever beginning.
    compiled: Mutex<HashMap<Shape, ShapeHelpers>>,
    /// Held while a shape is generated, so each assembly is loaded once.
    generating: Mutex<()>,
}

impl CoreClr {
    /// The helpers for a shape, generated on a thread outside managed code
    /// the first time the shape is asked for.
    fn handle_call_helpers(
        &self,
        argument_kinds: &[HandleCallArgumentKind],
        result_kind: HandleCallResultKind,
    ) -> Result<ShapeHelpers> {
        let shape: Shape = (argument_kinds.to_vec(), result_kind);
        let compiled = || {
            let helpers = self.handle_calls.compiled.lock();
            helpers
                .unwrap_or_else(PoisonError::into_inner)
                .get(&shape)
                .copied()
        };
        if let Some(helpers) = compiled() {
            return Ok(helpers);
        }
        if crate::gc_mode::is_cooperative() {
            return Err(Error::Other(format!(
                "a call with handles of this shape ({}) needs Runtime::warm_handle_call to have \
                 run before the thread entered cooperative mode",
                assembly_name(argument_kinds, result_kind)
            )));
        }
        let _generating = self.handle_calls.generating.lock();
        if let Some(helpers) = compiled() {
            return Ok(helpers);
        }
        // Loads the loader, which the lookups below go through.
        self.loader()?;
        let name = assembly_name(argument_kinds, result_kind);
        self.load_assembly_bytes(&assembly(self.major, argument_kinds, result_kind)?)?;
        let helpers = ShapeHelpers {
            preemptive: self.function_pointer(&name, HELPER_TYPE, PREEMPTIVE_HELPER)? as usize,
            cooperative: self.method_pointer(&name, HELPER_TYPE, COOPERATIVE_HELPER)? as usize,
        };
        // Compiled here, so that freeing a handle to the result or to a kept
        // exception needs no lookup later.
        self.warm_free_handle()?;
        let mut all = self.handle_calls.compiled.lock();
        all.as_mut()
            .unwrap_or_else(|poisoned| poisoned.get_mut())
            .insert(shape, helpers);
        Ok(helpers)
    }

    /// Generates and compiles the helpers for a shape of call.
    pub fn warm_handle_call(
        &self,
        argument_kinds: &[HandleCallArgumentKind],
        result_kind: HandleCallResultKind,
    ) -> Result<()> {
        self.handle_call_helpers(argument_kinds, result_kind)
            .map(drop)
    }

    /// Calls `ptr` with `arguments`, each handle replaced by its target
    /// inside the helper, and returns what the helper wrote for
    /// `result_kind`. A managed exception is [`Error::Managed`].
    pub fn call_with_handles(
        &self,
        ptr: usize,
        arguments: &[HandleCallArgument<'_>],
        result_kind: HandleCallResultKind,
    ) -> Result<RawHandleCallResult> {
        let returned =
            self.call_handle_helper(ptr, arguments, result_kind, std::ptr::null_mut())?;
        check_invoke(returned.status, returned.thrown)?;
        Ok(read_result(result_kind, returned.result))
    }

    /// As [`call_with_handles`](Self::call_with_handles), with a managed
    /// exception kept in a new `GCHandle` the helper made in its `catch`.
    /// An exception the helper could make no handle for is
    /// [`Error::Managed`].
    pub fn call_with_handles_keeping_exception(
        &self,
        ptr: usize,
        arguments: &[HandleCallArgument<'_>],
        result_kind: HandleCallResultKind,
    ) -> Result<RawHandleCallOutcome> {
        let mut exception = 0isize;
        let returned = self.call_handle_helper(ptr, arguments, result_kind, &mut exception)?;
        if exception == 0 {
            check_invoke(returned.status, returned.thrown)?;
            return Ok(RawHandleCallOutcome::Returned(read_result(
                result_kind,
                returned.result,
            )));
        }
        let (type_name, message) = describe_thrown(returned.status, returned.thrown);
        Ok(RawHandleCallOutcome::Threw(RawCaughtException {
            exception,
            type_name,
            message,
        }))
    }

    /// Calls `ptr` through the helper for the shape of `arguments` and
    /// `result_kind` and the calling thread's GC mode. `exception` is where
    /// the helper writes a `GCHandle` to an exception it caught, or null.
    fn call_handle_helper(
        &self,
        ptr: usize,
        arguments: &[HandleCallArgument<'_>],
        result_kind: HandleCallResultKind,
        exception: *mut isize,
    ) -> Result<HelperReturn> {
        crate::handle_call::check_argument_count(arguments.len(), MAX_HANDLE_CALL_ARGUMENTS)?;
        let mut kinds = [HandleCallArgumentKind::Integer; MAX_HANDLE_CALL_ARGUMENTS];
        let mut slots = [0u64; MAX_HANDLE_CALL_ARGUMENTS];
        for (index, argument) in arguments.iter().enumerate() {
            kinds[index] = argument.kind();
            slots[index] = argument.slot();
        }
        let helpers = self.handle_call_helpers(&kinds[..arguments.len()], result_kind)?;
        let helper = if crate::gc_mode::is_cooperative() {
            helpers.cooperative
        } else {
            helpers.preemptive
        };
        let mut result = 0u64;
        let mut thrown: Thrown = std::ptr::null_mut();
        // SAFETY: `helper` was generated for this shape, so it has the
        // signature of its arm; `slots` holds a slot for every argument it
        // reads, `result` and `thrown` are valid for what it writes, and
        // `exception` is null or valid for a handle.
        let status = unsafe {
            match result_kind {
                HandleCallResultKind::Nothing => std::mem::transmute::<usize, HelperWithoutResult>(
                    helper,
                )(
                    ptr, slots.as_ptr(), &mut thrown, exception
                ),
                HandleCallResultKind::Integer
                | HandleCallResultKind::Float32
                | HandleCallResultKind::Float64
                | HandleCallResultKind::String
                | HandleCallResultKind::Handle => {
                    std::mem::transmute::<usize, HelperWithResult>(helper)(
                        ptr,
                        slots.as_ptr(),
                        &mut result,
                        &mut thrown,
                        exception,
                    )
                }
            }
        };
        Ok(HelperReturn {
            status,
            thrown,
            result,
        })
    }
}

/// The 8 bytes a helper wrote for its result, read as `result_kind`.
fn read_result(result_kind: HandleCallResultKind, result: u64) -> RawHandleCallResult {
    match result_kind {
        HandleCallResultKind::Nothing => RawHandleCallResult::Nothing,
        HandleCallResultKind::Integer => RawHandleCallResult::Integer(result),
        HandleCallResultKind::Float32 => {
            RawHandleCallResult::Float32(f32::from_bits(result as u32))
        }
        HandleCallResultKind::Float64 => RawHandleCallResult::Float64(f64::from_bits(result)),
        HandleCallResultKind::String => {
            RawHandleCallResult::String((result != 0).then(|| read_cotask_utf16(result as *mut _)))
        }
        HandleCallResultKind::Handle => RawHandleCallResult::Handle(result as isize),
    }
}
