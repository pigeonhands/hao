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
//! opcodes. Dispatch is a single `HashMap` lookup falling back to a base handle,
//! so a VM is cheap to build and clone.

use std::collections::HashMap;
use std::rc::Rc;

use hao::dotnet::il::{Instruction, OpCode};

use crate::emul::Emulator;
use crate::interp::{Ctx, Step};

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

/// A VM: a per-opcode decision of how each opcode is handled, resolved as a base
/// handle plus a set of overrides. Build one from a preset ([`Vm::full`]) and
/// adjust it ([`Vm::override_op`], [`Vm::disable`]), then run through
/// [`VmOptions::vm`](crate::VmOptions::vm).
#[derive(Clone)]
pub struct Vm {
    overrides: HashMap<OpCode, OpCodeHandle>,
    base: OpCodeHandle,
}

impl Vm {
    /// Every opcode uses its built-in semantics — equivalent to running without
    /// a VM at all (the plain interpreter). The starting point for overrides.
    pub fn full() -> Self {
        Vm {
            overrides: HashMap::new(),
            base: OpCodeHandle::Default,
        }
    }

    /// Replace one opcode's handling with `f`. `f` may call
    /// [`builtin_step`](crate::interp::builtin_step) to delegate to the default.
    pub fn override_op(
        mut self,
        op: OpCode,
        f: impl Fn(&Instruction, &mut Emulator, &mut Ctx<'_, '_>) -> Step + 'static,
    ) -> Self {
        self.overrides.insert(op, OpCodeHandle::Handler(Rc::new(f)));
        self
    }

    /// Turn one opcode off: reaching it stops the run.
    pub fn disable(mut self, op: OpCode) -> Self {
        self.overrides.insert(op, OpCodeHandle::Disabled);
        self
    }

    /// How `op` is handled in this VM.
    pub(crate) fn handle(&self, op: OpCode) -> &OpCodeHandle {
        self.overrides.get(&op).unwrap_or(&self.base)
    }
}

impl Default for Vm {
    fn default() -> Self {
        Self::full()
    }
}
