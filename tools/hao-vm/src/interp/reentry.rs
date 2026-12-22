//! Calls an intrinsic makes back into the interpreter: a delegate it was
//! handed (a `Where` predicate, a `Sort` comparison), or an in-module
//! override of a virtual it models (`ToString`, `Equals`, `GetHashCode`).
//! Each runs as the `call` it amounts to, through the same routing as a call
//! in IL, on a stack of its own, under the run's static store, budget and
//! depth limit.

use hao::prelude::well_known::{ObjectMethod, WellKnownMethod};
use hao::prelude::TypeSig;

use hao::dotnet::il::{Instruction, MemberToken, OpCode, Operand};

use super::{
    collect_charges, delegates, dispatch, finish_all, route, CallEval, Ctx, Instantiation, RunCtx,
    Step,
};
use crate::emul::Emulator;
use crate::intrinsics::{Invoked, Thrown};
use crate::value::Value;

/// What a callback borrows from the run the intrinsic was called in.
pub(crate) struct Reentry<'c> {
    pub(crate) run: RunCtx<'c, 'c>,
    pub(crate) depth: usize,
    pub(crate) generics: &'c Instantiation,
}

impl Reentry<'_> {
    /// Calls `method` on `receiver` (for an instance method) with `args`.
    pub(crate) fn call(
        &mut self,
        method: MemberToken,
        receiver: Option<Value>,
        args: &[Value],
    ) -> Invoked {
        self.call_as(OpCode::Call, method, receiver, args)
    }

    /// Calls the virtual `method` on `receiver` with `args`, dispatched on
    /// the receiver's type.
    pub(crate) fn call_virtual(
        &mut self,
        method: MemberToken,
        receiver: &Value,
        args: &[Value],
    ) -> Invoked {
        if matches!(receiver, Value::Null) {
            return Invoked::Threw(Thrown {
                exception: crate::intrinsics::exceptions::runtime(
                    hao::prelude::well_known::SystemType::NullReferenceException,
                ),
                pending: Vec::new(),
            });
        }
        self.call_as(OpCode::Callvirt, method, Some(receiver.clone()), args)
    }

    /// Makes the call `opcode` (`call` or `callvirt`) of `method` makes.
    fn call_as(
        &mut self,
        opcode: OpCode,
        method: MemberToken,
        receiver: Option<Value>,
        args: &[Value],
    ) -> Invoked {
        let returns = method.with_method_sig(|sig| !sig.ret.is_void()) == Some(true);
        let mut emu = Emulator::with_max_stack(0, 0, args.len() + 1);
        emu.concrete = true;
        emu.budget.heap_left = self
            .run
            .opts
            .limits
            .heap_bytes
            .saturating_sub(self.run.report.heap_bytes);
        for value in receiver.into_iter().chain(args.iter().cloned()) {
            emu.push(value.value_copy());
        }
        let insn = Instruction::new(opcode, Operand::Token(method));
        let mut pending = Vec::new();
        let mut ctx = Ctx {
            run: self.run.reborrow(),
            depth: self.depth,
            code: &[],
            pc: 0,
            generics: self.generics,
            pending: &mut pending,
        };
        let step = route::dispatch_call(&insn, &mut emu, &mut ctx).unwrap_or(Step::Bail);
        match collect_charges(&mut emu, self.run.report, step) {
            Step::Advance if returns => Invoked::Value(emu.pop()),
            Step::Advance => Invoked::Void,
            Step::Throw(exception) => Invoked::Threw(Thrown { exception, pending }),
            // The routing of a call only advances, throws or bails.
            Step::Jump(_)
            | Step::Return(_)
            | Step::Rethrow
            | Step::Leave(_)
            | Step::EndFinally
            | Step::EndFilter(_)
            | Step::Bail => Invoked::Unevaluable,
        }
    }

    /// Runs `newobj constructor` on `args`: the new object, once its
    /// constructor returned.
    pub(crate) fn construct(&mut self, constructor: MemberToken, args: &[Value]) -> Invoked {
        let mut emu = Emulator::with_max_stack(0, 0, args.len() + 1);
        for value in args {
            emu.push(value.clone().value_copy());
        }
        let insn = Instruction::new(OpCode::Newobj, Operand::Token(constructor));
        let made =
            super::call::construct(&insn, &mut emu, self.generics, &mut self.run, self.depth);
        match made {
            CallEval::Void => Invoked::Value(emu.pop()),
            CallEval::Threw(exception, pending) => Invoked::Threw(Thrown { exception, pending }),
            CallEval::Value(_) | CallEval::Unevaluable => Invoked::Unevaluable,
        }
    }

    /// Takes `thrown` as a `catch` in the intrinsic would: the `finally`
    /// blocks it left run, and the exception is the caller's. `None` when one
    /// of them couldn't be run to the end.
    pub(crate) fn catch(&mut self, thrown: Thrown) -> Option<Value> {
        finish_all(thrown.pending, &mut self.run).then_some(thrown.exception)
    }

    /// Runs `delegate` (or a function pointer) on `args`.
    /// A combined delegate calls each of its delegates in turn: the last
    /// one's result comes back, and a throw stops the rest.
    pub(crate) fn invoke_delegate(&mut self, delegate: &Value, args: &[Value]) -> Invoked {
        if let Some((method, target)) = delegates::callee(delegate) {
            return self.call(method, target, args);
        }
        let Some(list) = delegates::invocation_list(delegate) else {
            return Invoked::Unevaluable;
        };
        let mut last = Invoked::Unevaluable;
        for single in &list {
            last = match delegates::callee(single) {
                Some((method, target)) => self.call(method, target, args),
                None => Invoked::Unevaluable,
            };
            if !matches!(last, Invoked::Value(_) | Invoked::Void) {
                break;
            }
        }
        last
    }

    /// Runs `receiver`'s in-module override of `method`.
    pub(crate) fn call_override(
        &mut self,
        receiver: &Value,
        method: WellKnownMethod,
        args: &[Value],
    ) -> Invoked {
        let (name, params, ret) = match method {
            WellKnownMethod::Object(ObjectMethod::ToString) => {
                ("ToString", vec![], TypeSig::STRING)
            }
            WellKnownMethod::Object(ObjectMethod::GetHashCode) => {
                ("GetHashCode", vec![], TypeSig::INT32)
            }
            WellKnownMethod::Object(ObjectMethod::EqualsObj) => {
                ("Equals", vec![TypeSig::OBJECT], TypeSig::BOOL)
            }
            // Not a virtual an override is looked up for.
            _ => return Invoked::Unevaluable,
        };
        let Some(found) = dispatch::override_named(receiver, name, &params, &ret) else {
            return Invoked::NoOverride;
        };
        // A boxed struct's method runs on the struct inside the box.
        let this = match receiver.boxed_object() {
            Some(object) => Value::Object(object.clone()),
            None => receiver.clone(),
        };
        self.call(MemberToken::Method(found), Some(this), args)
    }
}
