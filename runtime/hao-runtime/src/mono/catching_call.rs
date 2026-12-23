//! Calls that catch what the method throws and keep it in a GC handle,
//! through a managed helper generated for each shape of call (see
//! [`super::catching_helper`]), and the entry point that throws a kept
//! exception again.

use std::{
    collections::HashMap,
    sync::{Mutex, PoisonError},
};

use super::{
    backend::copy_string,
    catching_helper::{
        call_assembly, call_assembly_name, rethrow_assembly, ReturnKind, SlotKind, CALL_HELPER,
        CALL_TYPE, RETHROW_HELPER, RETHROW_TYPE,
    },
    Mono, Ptr,
};
use crate::caught_exception::{RawCaughtException, RawHandleCallOutcome};
use crate::error::{Error, Result};
use crate::handle_call::{
    HandleCallArgument, HandleCallArgumentKind, HandleCallResultKind, RawHandleCallResult,
    MAX_HANDLE_CALL_ARGUMENTS,
};

/// A shape's helper: `target`, the argument slots, where to write the
/// result. Returns what `target` threw, or null.
type Helper = unsafe extern "C" fn(usize, *const u64, *mut u64) -> Ptr;

/// The slot kinds and the return kind one helper was generated for.
type Shape = (Vec<SlotKind>, ReturnKind);

/// The helpers generated so far.
#[derive(Default)]
pub(super) struct CatchingCallHelpers {
    /// Each shape's compiled helper. Locked only to look a shape up or add
    /// one, never across a call into the runtime.
    compiled: Mutex<HashMap<Shape, usize>>,
    /// Held while a helper is generated, so each assembly is loaded once.
    /// Its holder allocates and so may wait for a collection, which a thread
    /// waiting for this lock must not hold up.
    generating: Mutex<()>,
}

fn slot_kind(kind: HandleCallArgumentKind) -> SlotKind {
    match kind {
        HandleCallArgumentKind::Handle | HandleCallArgumentKind::Integer => SlotKind::Integer,
        HandleCallArgumentKind::Float32 => SlotKind::Float32,
        HandleCallArgumentKind::Float64 => SlotKind::Float64,
    }
}

fn return_kind(kind: HandleCallResultKind) -> ReturnKind {
    match kind {
        HandleCallResultKind::Nothing => ReturnKind::Nothing,
        HandleCallResultKind::Integer
        | HandleCallResultKind::String
        | HandleCallResultKind::Handle => ReturnKind::Integer,
        HandleCallResultKind::Float32 => ReturnKind::Float32,
        HandleCallResultKind::Float64 => ReturnKind::Float64,
    }
}

impl Mono {
    /// The compiled helper for a shape, generated the first time the shape
    /// is asked for.
    fn catching_call_helper(&self, slots: &[SlotKind], returns: ReturnKind) -> Result<usize> {
        let shape: Shape = (slots.to_vec(), returns);
        let compiled = || {
            let helpers = self.catching_calls.compiled.lock();
            helpers
                .unwrap_or_else(PoisonError::into_inner)
                .get(&shape)
                .copied()
        };
        if let Some(helper) = compiled() {
            return Ok(helper);
        }
        let _generating = self.lock_waiting_gc_safe(&self.catching_calls.generating);
        if let Some(helper) = compiled() {
            return Ok(helper);
        }
        let name = call_assembly_name(slots, returns);
        let image = call_assembly(slots, returns)?;
        let helper = self.in_managed_code(|| {
            self.load_assembly_bytes(&name, &image)?;
            self.method_pointer(&name, CALL_TYPE, CALL_HELPER)
        })? as usize;
        let mut all = self.catching_calls.compiled.lock();
        all.as_mut()
            .unwrap_or_else(|poisoned| poisoned.get_mut())
            .insert(shape, helper);
        Ok(helper)
    }

    /// Generates and compiles the helper for a shape of call.
    pub(super) fn warm_handle_call(
        &self,
        argument_kinds: &[HandleCallArgumentKind],
        result_kind: HandleCallResultKind,
    ) -> Result<()> {
        let slots: Vec<SlotKind> = argument_kinds.iter().copied().map(slot_kind).collect();
        self.catching_call_helper(&slots, return_kind(result_kind))
            .map(drop)
    }

    /// Calls `method_pointer` with `arguments`, each handle replaced by its
    /// object, through the helper for their shape, and reads the result as
    /// `result_kind`. What the method throws is caught by the helper and
    /// kept in a new GC handle.
    ///
    /// # Safety
    /// `method_pointer` is a compiled method taking those arguments and
    /// returning that kind of result.
    pub(super) unsafe fn call_with_handles_keeping_exception(
        &self,
        method_pointer: usize,
        arguments: &[HandleCallArgument<'_>],
        result_kind: HandleCallResultKind,
    ) -> Result<RawHandleCallOutcome> {
        crate::handle_call::check_argument_count(arguments.len(), MAX_HANDLE_CALL_ARGUMENTS)?;
        let mut kinds = [SlotKind::Integer; MAX_HANDLE_CALL_ARGUMENTS];
        for (kind, argument) in kinds.iter_mut().zip(arguments) {
            *kind = slot_kind(argument.kind());
        }
        let helper =
            self.catching_call_helper(&kinds[..arguments.len()], return_kind(result_kind))?;
        // One stretch of managed code (see `gc_region`): the objects'
        // addresses, the result's and the exception's stay on this thread's
        // stack, where the collector neither moves nor frees what they name,
        // until a handle or a copy has taken each over.
        self.in_managed_code(|| {
            let mut slots = [0u64; MAX_HANDLE_CALL_ARGUMENTS];
            for (slot, argument) in slots.iter_mut().zip(arguments) {
                *slot = match *argument {
                    HandleCallArgument::Handle(handle) if handle.is_null() => 0,
                    HandleCallArgument::Handle(handle) => {
                        (unsafe { (self.api.gchandle_get_target)(handle.as_raw() as u32) }) as u64
                    }
                    HandleCallArgument::Integer(value) => value,
                    HandleCallArgument::Float32(value) => u64::from(value.to_bits()),
                    HandleCallArgument::Float64(value) => value.to_bits(),
                };
            }
            let mut result = 0u64;
            // SAFETY: `helper` was generated for this shape, `slots` holds a
            // slot for every argument it reads and `result` is valid for
            // what it writes; the rest is this function's contract.
            let thrown = unsafe {
                std::mem::transmute::<usize, Helper>(helper)(
                    method_pointer,
                    slots.as_ptr(),
                    &mut result,
                )
            };
            if !thrown.is_null() {
                let exception = self.object_handle(thrown as u64);
                let Error::Managed { type_name, message } = self.thrown(thrown) else {
                    unreachable!("a thrown exception is described as a managed error");
                };
                return Ok(RawHandleCallOutcome::Threw(RawCaughtException {
                    exception,
                    type_name,
                    message,
                }));
            }
            Ok(RawHandleCallOutcome::Returned(match result_kind {
                HandleCallResultKind::Nothing => RawHandleCallResult::Nothing,
                HandleCallResultKind::Integer => RawHandleCallResult::Integer(result),
                HandleCallResultKind::Float32 => {
                    RawHandleCallResult::Float32(f32::from_bits(result as u32))
                }
                HandleCallResultKind::Float64 => {
                    RawHandleCallResult::Float64(f64::from_bits(result))
                }
                // SAFETY: the method returned a string or null.
                HandleCallResultKind::String => {
                    RawHandleCallResult::String(unsafe { copy_string(result) }?)
                }
                HandleCallResultKind::Handle => {
                    RawHandleCallResult::Handle(self.object_handle(result))
                }
            }))
        })
    }

    /// `Hao.Rethrower::Rethrow`'s compiled code, generated on first use.
    pub(super) fn rethrow_entry(&self) -> Result<usize> {
        if let Some(&entry) = self.rethrow.get() {
            return Ok(entry);
        }
        let _generating = self.lock_waiting_gc_safe(&self.catching_calls.generating);
        if let Some(&entry) = self.rethrow.get() {
            return Ok(entry);
        }
        let image = rethrow_assembly()?;
        let entry = self.in_managed_code(|| {
            self.load_assembly_bytes(RETHROW_TYPE, &image)?;
            self.method_pointer(RETHROW_TYPE, RETHROW_TYPE, RETHROW_HELPER)
        })? as usize;
        Ok(*self.rethrow.get_or_init(|| entry))
    }
}
