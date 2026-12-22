//! Assembling a VM from per-opcode handles.
//!
//! The default semantics of every opcode live in one place
//! ([`builtin_step`](crate::interp::builtin_step)). A [`Vm`] is just a decision,
//! per opcode, of how that opcode is handled: use the built-in semantics
//! ([`OpCodeHandle::Default`]), run an embedder-supplied closure instead
//! ([`OpCodeHandle::Handler`]), or refuse it ([`OpCodeHandle::Disabled`]). An
//! embedder hands a [`Vm`] to a run through
//! [`VmOptions::vm`](crate::VmOptions::vm); with none, every opcode is `Default`
//! (identical to the plain interpreter).
//!
//! This is the seam for sandboxing (register only the opcodes untrusted code may
//! use, so it *cannot* allocate or call) and for overriding or tracing specific
//! opcodes. Dispatch is one lookup in a table with a slot per opcode.
//!
//! Build one from a preset — [`Vm::full`] (every opcode enabled),
//! [`Vm::empty`] (none, to [`enable`](Vm::enable) an allow-list on) or
//! [`Vm::sandbox`] (the computation opcodes only) — and adjust it with
//! [`Vm::override_op`], [`Vm::disable`] and [`Vm::inspect`]. What a run does when
//! it reaches a [`Disabled`](OpCodeHandle::Disabled) opcode is set separately by
//! the [`OnMissing`] policy on [`VmOptions`](crate::VmOptions), so one VM can run
//! both loudly and quietly.
//!
//! Because [`builtin_step`](crate::builtin_step) is public, an override can *wrap*
//! the built-in semantics — the decorator pattern — rather than reimplement them:
//!
//! ```
//! use std::cell::Cell;
//! use std::rc::Rc;
//! use hao::dotnet::il::{Emitter, OpCode};
//! use hao_vm::{builtin_step, eval_with_statics_options, StaticStore, Value, Vm, VmOptions};
//!
//! // int Inc(int x) => x + 1;
//! let body = Emitter::build(|e| {
//!     e.ldarg(0);
//!     e.ldc_i4(1);
//!     e.op(OpCode::Add);
//!     e.ret();
//! });
//!
//! // Count every `add`, then delegate to the built-in handling so the result
//! // is unchanged.
//! let adds = Rc::new(Cell::new(0u32));
//! let tally = adds.clone();
//! let vm = Vm::full().override_op(OpCode::Add, move |insn, emu, ctx| {
//!     tally.set(tally.get() + 1);
//!     builtin_step(insn, emu, ctx)
//! });
//! let opts = VmOptions { vm: Some(&vm), ..VmOptions::default() };
//! let out = eval_with_statics_options(&body, &[Value::I32(41)], &mut StaticStore::new(), opts);
//! assert_eq!(out, Some(Value::I32(42)));
//! assert_eq!(adds.get(), 1);
//! ```

use std::rc::Rc;

use hao::dotnet::il::{Instruction, MethodBody, OpCode};

use crate::emul::Emulator;
use crate::interp::{Ctx, Step};

/// What a run does when it reaches an opcode no registered handle allows (an
/// [`OpCodeHandle::Disabled`] slot). Either way the run stops and
/// [`VmReport::missing`](crate::VmReport::missing) records the opcode (the
/// "with some info" trail); the policy only changes how
/// [`run_method_explained_with`](crate::run_method_explained_with) reports it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
pub enum OnMissing {
    /// Surface it loudly as [`VmError::MissingCapability`](crate::VmError::MissingCapability)
    /// — catches an embedder misconfiguration. The default.
    #[default]
    Error,
    /// Treat it as an ordinary "couldn't fold" bail (the explained entry returns
    /// the usual unresolved error). The choice when reaching an unregistered
    /// opcode is expected — e.g. a decrypter that simply doesn't fold.
    Bail,
}

/// An embedder-supplied opcode handler: given the instruction, the machine
/// state and the run context, it produces the [`Step`] the driver takes next. It
/// may call [`builtin_step`](crate::interp::builtin_step) to delegate to the
/// default semantics (the decorator pattern). Boxed in an [`Rc`] so it can
/// capture state and the owning [`Vm`] stays cheap to clone.
pub type OpHandler = Rc<dyn Fn(&Instruction, &mut Emulator, &mut Ctx<'_, '_>) -> Step>;

/// How one opcode is handled by a [`Vm`].
#[derive(Clone)]
pub enum OpCodeHandle {
    /// Not available in this VM — reaching it stops the run (see the on-missing
    /// policy; today a plain bail).
    Disabled,
    /// Use the built-in semantics ([`builtin_step`](crate::interp::builtin_step)).
    Default,
    /// Run this closure instead of the built-in semantics.
    Handler(OpHandler),
}

/// A VM: a per-opcode decision of how each opcode is handled. Build one from a preset ([`Vm::full`]) and
/// adjust it ([`Vm::override_op`], [`Vm::disable`]), then run through
/// [`VmOptions::vm`](crate::VmOptions::vm).
/// A per-instruction observer installed with [`Vm::inspect`] — called just
/// before each instruction executes, for tracing/logging.
pub type Inspector = Rc<dyn Fn(&Instruction)>;

#[derive(Clone)]
pub struct Vm {
    /// Each opcode's handle, in its [`slot`].
    handles: Vec<OpCodeHandle>,
    inspector: Option<Inspector>,
}

/// The number of slots: 256 for the one-byte opcodes and as many again for
/// the `0xFE`-prefixed ones.
const SLOTS: usize = 0x200;

/// The index of `op`'s handle in [`Vm::handles`].
fn slot(op: OpCode) -> usize {
    let value = usize::from(op.value());
    if value < 0x100 {
        value
    } else {
        0x100 + (value & 0xFF)
    }
}

/// Every opcode: the one-byte ones, then the `0xFE`-prefixed ones.
fn all_opcodes() -> impl Iterator<Item = OpCode> {
    (0..=0xFFu16)
        .chain(0xFE00..=0xFEFF)
        .filter_map(OpCode::from_repr)
}

/// Whether `op` only computes on values, locals, arguments and storage the
/// method already holds: what [`Vm::sandbox`] enables.
fn computes_on_what_it_was_given(op: OpCode) -> bool {
    use crate::opcodes;
    if matches!(op, OpCode::Newarr) {
        return false;
    }
    opcodes::is_value(op)
        || opcodes::is_array(op)
        || opcodes::is_branch(op)
        || opcodes::is_pointer_read(op)
        || opcodes::is_pointer_write(op)
        || opcodes::is_checked_conversion(op)
        || opcodes::is_exception_flow(op)
        || matches!(
            op,
            OpCode::Ret
                | OpCode::Ldloca
                | OpCode::Ldloca_S
                | OpCode::Ldfld
                | OpCode::Stfld
                | OpCode::Sizeof
                | OpCode::Isinst
                | OpCode::Castclass
                | OpCode::Unbox
                | OpCode::Unbox_Any
                | OpCode::Cpblk
                | OpCode::Initblk
                | OpCode::Ckfinite
                | OpCode::Volatile
                | OpCode::Readonly
                | OpCode::Unaligned
                | OpCode::No
                | OpCode::Break
        )
}

impl Vm {
    /// Every opcode uses its built-in semantics — equivalent to running without
    /// a VM at all (the plain interpreter). The starting point for overrides.
    pub fn full() -> Self {
        Vm {
            handles: vec![OpCodeHandle::Default; SLOTS],
            inspector: None,
        }
    }

    /// No opcode is available: the starting point for an allow-list, built
    /// up with [`enable`](Self::enable) and [`enable_all`](Self::enable_all).
    /// An opcode a later version of the VM learns stays off.
    ///
    /// ```
    /// use hao::dotnet::il::{Emitter, OpCode};
    /// use hao_vm::Vm;
    ///
    /// // int Inc(int x) => x + 1;
    /// let body = Emitter::build(|e| {
    ///     e.ldarg(0).ldc_i4(1).op(OpCode::Add).ret();
    /// });
    /// let vm = Vm::empty().enable_all([OpCode::Ldarg_0, OpCode::Ldc_I4_1, OpCode::Ret]);
    /// assert_eq!(vm.can_run(&body), Err(OpCode::Add));
    /// assert_eq!(vm.enable(OpCode::Add).can_run(&body), Ok(()));
    /// ```
    pub fn empty() -> Self {
        Vm {
            handles: vec![OpCodeHandle::Disabled; SLOTS],
            inspector: None,
        }
    }

    /// A computation-only sandbox for running untrusted IL: an allow-list of
    /// the opcodes that compute on what the method was given. It can do
    /// arithmetic, comparisons and conversions, load constants (string
    /// literals included), use its locals and arguments, branch and handle
    /// exceptions, test and unbox types, and read and write the arrays,
    /// objects and pointers passed to it.
    ///
    /// Everything else is off, so the method **cannot** invoke or allocate:
    /// no `call`, `callvirt`, `calli`, `jmp` or `newobj`, no `constrained.`
    /// call, no function pointer (`ldftn`, `ldvirtftn`), no `newarr`,
    /// `localloc`, `box` or `initobj`, and no static field (whose first use
    /// could run a type initializer). Combine with a tight
    /// [`VmLimits`](crate::VmLimits) for the step budget. Reaching a disabled
    /// opcode follows the on-missing policy; [`disabled`](Self::disabled)
    /// lists them.
    ///
    /// ```
    /// use hao::dotnet::il::OpCode;
    /// use hao_vm::Vm;
    ///
    /// let off: Vec<OpCode> = Vm::sandbox().disabled().collect();
    /// assert!(off.contains(&OpCode::Calli) && off.contains(&OpCode::Localloc));
    /// assert!(!off.contains(&OpCode::Mul));
    /// ```
    pub fn sandbox() -> Self {
        Self::empty().enable_all(all_opcodes().filter(|op| computes_on_what_it_was_given(*op)))
    }

    /// Turn one opcode on, with its built-in semantics.
    pub fn enable(mut self, op: OpCode) -> Self {
        self.handles[slot(op)] = OpCodeHandle::Default;
        self
    }

    /// [`enable`](Self::enable) each of `ops`.
    pub fn enable_all(mut self, ops: impl IntoIterator<Item = OpCode>) -> Self {
        for op in ops {
            self.handles[slot(op)] = OpCodeHandle::Default;
        }
        self
    }

    /// The opcodes this VM refuses, in encoding order.
    pub fn disabled(&self) -> impl Iterator<Item = OpCode> + '_ {
        all_opcodes().filter(|op| matches!(self.handle(*op), OpCodeHandle::Disabled))
    }

    /// Replace one opcode's handling with `f`. `f` may call
    /// [`builtin_step`](crate::interp::builtin_step) to delegate to the default.
    pub fn override_op(
        mut self,
        op: OpCode,
        f: impl Fn(&Instruction, &mut Emulator, &mut Ctx<'_, '_>) -> Step + 'static,
    ) -> Self {
        self.handles[slot(op)] = OpCodeHandle::Handler(Rc::new(f));
        self
    }

    /// Turn one opcode off: reaching it stops the run.
    pub fn disable(mut self, op: OpCode) -> Self {
        self.handles[slot(op)] = OpCodeHandle::Disabled;
        self
    }

    /// Observe every instruction just before it executes — for tracing/logging.
    /// `f` runs, then the instruction proceeds through its normal handle, so
    /// "log every opcode, then run it" is one call. (To *change* an opcode's
    /// behaviour, override it and delegate to
    /// [`builtin_step`](crate::builtin_step) instead.)
    pub fn inspect(mut self, f: impl Fn(&Instruction) + 'static) -> Self {
        self.inspector = Some(Rc::new(f));
        self
    }

    /// Checks that every opcode `body` uses has a handle that isn't
    /// [`Disabled`](OpCodeHandle::Disabled) — i.e. this VM can run `body` without
    /// hitting a missing capability. Returns the first offending opcode. A
    /// pre-flight for the sandbox: refuse untrusted input up front rather than
    /// partway through.
    pub fn can_run(&self, body: &MethodBody) -> Result<(), OpCode> {
        for insn in &body.instructions {
            if matches!(self.handle(insn.opcode), OpCodeHandle::Disabled) {
                return Err(insn.opcode);
            }
        }
        Ok(())
    }

    /// How `op` is handled in this VM.
    pub(crate) fn handle(&self, op: OpCode) -> &OpCodeHandle {
        &self.handles[slot(op)]
    }

    /// Runs the installed inspector (if any) on `insn` before it executes.
    pub(crate) fn observe(&self, insn: &Instruction) {
        if let Some(f) = &self.inspector {
            f(insn);
        }
    }
}

impl Default for Vm {
    fn default() -> Self {
        Self::full()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_opcode_has_its_own_slot() {
        let opcodes: Vec<OpCode> = (0..=u16::MAX).filter_map(OpCode::from_repr).collect();
        assert!(opcodes.len() > 200);
        let mut slots: Vec<usize> = opcodes.iter().map(|op| slot(*op)).collect();
        assert!(slots.iter().all(|slot| *slot < SLOTS));
        slots.sort_unstable();
        slots.dedup();
        assert_eq!(slots.len(), opcodes.len());
    }
}
