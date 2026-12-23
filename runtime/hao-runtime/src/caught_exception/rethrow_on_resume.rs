//! Throwing a kept exception from a hook that can resume at an address but
//! not set a register.
//!
//! [`Runtime::rethrow_entry`] takes the exception's handle in the first
//! argument register. A hooking library that restores the hooked method's
//! entry state and resumes at an address of the hook's choice puts the
//! method's own arguments back in the registers. So the hook resumes at a
//! few instructions of this module's: they pick the handle up from where
//! this thread left it and jump on to the entry.

use std::cell::Cell;

use super::CaughtException;
use crate::{Result, Runtime};

/// What [`throw_pending`] needs: where to jump, and with what.
#[repr(C)]
#[derive(Clone, Copy)]
struct Rethrow {
    exception: isize,
    entry: usize,
}

thread_local! {
    /// The exception this thread is about to throw, from
    /// [`CaughtException::rethrow_on_resume`] until the hook has resumed.
    static PENDING: Cell<Rethrow> = const { Cell::new(Rethrow { exception: 0, entry: 0 }) };
}

impl Runtime {
    /// Compiles what [`CaughtException::rethrow_on_resume`] jumps to. Call
    /// it when a hook is installed, off any detour: a CoreCLR thread in
    /// cooperative mode cannot do it, unless
    /// [`warm_try_call`](Self::warm_try_call) has.
    pub fn prepare_rethrow(&self) -> Result<()> {
        self.rethrow_entry().map(drop)
    }
}

impl CaughtException {
    /// Has the calling thread throw this exception when it resumes at the
    /// returned address, and gives the handle up to that.
    ///
    /// For a hook whose library restores the state the hooked method was
    /// entered with (its registers, its caller's return address on top of
    /// the stack) and then jumps to an address the hook picks. The hook
    /// returns this address in place of the original's; the method's caller
    /// catches the exception. This is
    /// [`into_rethrow_argument`](Self::into_rethrow_argument) and
    /// [`Runtime::rethrow_entry`] for a hook that has no say in the
    /// registers; what the [module docs](crate::caught_exception) say of the
    /// jump holds here too.
    ///
    /// Resume there on this thread, once, before calling this again on it.
    /// An address that is never resumed at leaks the exception.
    ///
    /// # Errors
    /// When the rethrow entry is not compiled and this thread cannot do it:
    /// see [`Runtime::prepare_rethrow`]. After that has succeeded this does
    /// too.
    ///
    /// ```no_run
    /// use hao_runtime::{
    ///     HandleCallArgument, HandleCallOutcome, HandleCallResultKind, Result, Runtime,
    /// };
    ///
    /// /// What the hooking library does once the hook has returned.
    /// enum Next {
    ///     Return(u64),
    ///     ResumeAt(usize),
    /// }
    ///
    /// /// The body of a hook over `static void Save(int slot)`, installed after
    /// /// `runtime.prepare_rethrow()`; `original` is the method's own code.
    /// fn on_save(runtime: &Runtime, original: usize, slot: u64) -> Result<Next> {
    ///     let arguments = [HandleCallArgument::Integer(slot)];
    ///     // SAFETY: `original` takes an int and returns nothing.
    ///     let outcome = unsafe {
    ///         runtime.call_with_handles_keeping_exception(
    ///             original,
    ///             &arguments,
    ///             HandleCallResultKind::Nothing,
    ///         )
    ///     }?;
    ///     Ok(match outcome {
    ///         HandleCallOutcome::Returned(_) => Next::Return(0),
    ///         HandleCallOutcome::Threw(caught) => Next::ResumeAt(caught.rethrow_on_resume()?),
    ///     })
    /// }
    /// ```
    pub fn rethrow_on_resume(self) -> Result<usize> {
        let entry = self.exception.runtime().rethrow_entry()?;
        PENDING.set(Rethrow {
            exception: self.into_rethrow_argument(),
            entry,
        });
        Ok(throw_pending as *const () as usize)
    }
}

/// Writes what this thread is to throw to `rethrow`.
///
/// # Safety
/// `rethrow` is valid for the write.
unsafe extern "C" fn take_pending(rethrow: *mut Rethrow) {
    // SAFETY: the caller's contract.
    unsafe { rethrow.write(PENDING.get()) };
}

/// Entered as the hooked method was, with its caller's return address on top
/// of the stack, and leaves it so. The method's arguments are of no more use;
/// the callee-saved registers are not touched.
#[cfg(not(windows))]
#[unsafe(naked)]
unsafe extern "C" fn throw_pending() {
    core::arch::naked_asm!(
        // A `Rethrow`, and what aligns the stack for the call.
        "sub rsp, 24",
        "mov rdi, rsp",
        "call {take_pending}",
        "mov rdi, [rsp]",
        "mov rax, [rsp + 8]",
        "add rsp, 24",
        "jmp rax",
        take_pending = sym take_pending,
    );
}

/// Entered as the hooked method was, with its caller's return address on top
/// of the stack, and leaves it so. The method's arguments are of no more use;
/// the callee-saved registers are not touched.
#[cfg(windows)]
#[unsafe(naked)]
unsafe extern "C" fn throw_pending() {
    core::arch::naked_asm!(
        // The callee's shadow space, a `Rethrow`, and what aligns the stack
        // for the call.
        "sub rsp, 56",
        "lea rcx, [rsp + 32]",
        "call {take_pending}",
        "mov rcx, [rsp + 32]",
        "mov rax, [rsp + 40]",
        "add rsp, 56",
        "jmp rax",
        take_pending = sym take_pending,
    );
}
