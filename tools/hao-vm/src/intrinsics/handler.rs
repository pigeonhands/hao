//! The interface the interpreter calls BCL methods through. A run asks its
//! [`Host::intrinsics`](crate::Host::intrinsics) handler about every call,
//! `newobj` and static-field read of a catalog member; the handler answers
//! with an [`Intrinsic`]. [`DefaultIntrinsics`](crate::DefaultIntrinsics) is the
//! built-in handler, and a custom one can handle some members and pass the
//! rest to it.

use hao::dotnet::il::{Instruction, MemberToken};
use hao::dotnet::signature::{MethodSig, TypeSig};
use hao::prelude::well_known::{WellKnownField, WellKnownMethod};

use crate::emul::Emulator;
use crate::interp::reentry::Reentry;
use crate::interp::Suspended;
use crate::value::Value;

/// How an intrinsics handler answered.
#[derive(Debug)]
pub enum Intrinsic {
    /// Handled: the handler popped the arguments; the VM pushes this result.
    Value(Value),
    /// Handled, with its whole stack effect applied: a void method, or a
    /// handler that pushed its own result.
    Applied,
    /// Not handled: whatever the handler popped or pushed is undone, and the
    /// call takes the unmodeled-call path (its arguments consumed, an
    /// `Unknown` result). A handler can pop first and decide after, but must
    /// not have made another change (a write through a reference, to a static)
    /// before answering this. A callback it made
    /// ([`IntrinsicCall::invoke_delegate`], [`IntrinsicCall::call_override`])
    /// is such a change: answering this after one is recorded as a
    /// [`VmWarning::UnhandledAfterCallback`](crate::VmWarning::UnhandledAfterCallback).
    Unhandled,
    /// Handled, but an argument it needs isn't known: the run is abandoned.
    Unevaluable,
    /// A callback threw, and the exception leaves the call: the handler passes
    /// on what [`Invoked::Threw`] gave it.
    Threw(Thrown),
}

/// An exception a callback threw, on its way out of the intrinsic that made
/// the call.
pub struct Thrown {
    /// The exception object.
    pub exception: Value,
    /// The frames it left inside the callback, whose `finally` blocks run once
    /// a handler takes it.
    pub(crate) pending: Vec<Suspended>,
}

impl Thrown {
    /// An exception the handler throws itself, as the modeled method would
    /// (an `ArgumentOutOfRangeException` for a date out of range, …).
    pub fn new(exception: Value) -> Self {
        Thrown {
            exception,
            pending: Vec::new(),
        }
    }
}

impl std::fmt::Debug for Thrown {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Thrown")
            .field("exception", &self.exception)
            .field("frames_left", &self.pending.len())
            .finish()
    }
}

/// How a callback into the interpreter ended.
#[derive(Debug)]
pub enum Invoked {
    /// It returned this value.
    Value(Value),
    /// It returned, with no value (a `void` method).
    Void,
    /// [`IntrinsicCall::call_override`]: the receiver's type doesn't override
    /// the method, so the handler's own model of it applies.
    NoOverride,
    /// It threw: answer [`Intrinsic::Threw`] with this, or catch it as the
    /// modeled method would.
    Threw(Thrown),
    /// It couldn't be run to the end (an unknown value, a limit, no callback
    /// support in this call): the handler answers
    /// [`Intrinsic::Unevaluable`].
    Unevaluable,
}

/// A call or `newobj` an intrinsics handler is asked about: the evaluation
/// stack, the callee's token, and where the call sits in its method.
pub struct IntrinsicCall<'c> {
    /// The stack, with the call's arguments on top (receiver first). It is the
    /// whole frame's stack: an answer that leaves it at a depth the call's
    /// signature doesn't account for is recorded in
    /// [`VmReport::warnings`](crate::VmReport::warnings).
    pub emu: &'c mut Emulator,
    /// The callee, as the instruction references it.
    pub token: &'c MemberToken,
    pub(crate) code: &'c [Instruction],
    pub(crate) pc: usize,
    /// The run a callback goes into; `None` where none can be made.
    pub(crate) reentry: Option<Reentry<'c>>,
    /// Whether the handler made a callback.
    pub(crate) called_back: bool,
}

impl<'c> IntrinsicCall<'c> {
    pub(crate) fn new(
        emu: &'c mut Emulator,
        token: &'c MemberToken,
        code: &'c [Instruction],
        pc: usize,
    ) -> Self {
        Self {
            emu,
            token,
            code,
            pc,
            reentry: None,
            called_back: false,
        }
    }

    /// Charges `bytes` of storage the answer allocates (a collection's
    /// elements, a buffer) to the run's heap budget
    /// ([`VmLimits::heap_bytes`](crate::VmLimits::heap_bytes)). `false` when
    /// the budget can't cover it: answer [`Intrinsic::Unevaluable`], and the
    /// run stops on [`Limit::HeapBytes`](crate::Limit::HeapBytes). A string
    /// or array the answer returns is charged by the VM itself.
    pub fn allocate(&mut self, bytes: usize) -> bool {
        self.emu.allocate(bytes).is_some()
    }

    /// This call, able to call back into the run it was made in.
    pub(crate) fn with_reentry(self, reentry: Reentry<'c>) -> Self {
        Self {
            reentry: Some(reentry),
            ..self
        }
    }

    /// The sequence number of this run's next `Guid.NewGuid`, for
    /// [`EnvProvider::new_guid`](crate::EnvProvider::new_guid); `None`
    /// outside a run.
    pub(crate) fn next_guid_sequence(&mut self) -> Option<u64> {
        Some(self.reentry.as_mut()?.run.statics.next_guid_sequence())
    }

    /// Runs `delegate` (a delegate or function pointer) on `args`, the way
    /// its `Invoke` would: an in-module method's IL is interpreted, a BCL
    /// method reaches its intrinsic. The callback shares the run's statics,
    /// step budget and call depth.
    pub fn invoke_delegate(&mut self, delegate: &Value, args: &[Value]) -> Invoked {
        let Some(reentry) = self.reentry.as_mut() else {
            return Invoked::Unevaluable;
        };
        self.called_back = true;
        reentry.invoke_delegate(delegate, args)
    }

    /// Calls `method` on `receiver` (for an instance method; a struct's by
    /// a pointer to it) with `args`, as a `call` would: exactly the method
    /// named, with no virtual dispatch. An in-module method's IL is
    /// interpreted; a BCL method reaches its intrinsic. The callback shares
    /// the run's statics, step budget and call depth.
    ///
    /// ```
    /// use hao::dotnet::il::MemberToken;
    /// use hao_vm::{Intrinsic, IntrinsicCall, Invoked, Value};
    ///
    /// /// Answers a call with what the module's own `helper(int)` returns.
    /// fn through_helper(call: &mut IntrinsicCall<'_>, helper: MemberToken) -> Intrinsic {
    ///     let args = call.pop_args();
    ///     match call.call_method(helper, None, &args) {
    ///         Invoked::Value(value) => Intrinsic::Value(value),
    ///         Invoked::Threw(thrown) => Intrinsic::Threw(thrown),
    ///         _ => Intrinsic::Unevaluable,
    ///     }
    /// }
    /// ```
    pub fn call_method(
        &mut self,
        method: MemberToken,
        receiver: Option<Value>,
        args: &[Value],
    ) -> Invoked {
        let Some(reentry) = self.reentry.as_mut() else {
            return Invoked::Unevaluable;
        };
        self.called_back = true;
        reentry.call(method, receiver, args)
    }

    /// Calls the virtual `method` on `receiver` with `args`, as a `callvirt`
    /// would: the override the receiver's type has for it runs, or `method`
    /// itself when there is none. A null `receiver` throws
    /// `NullReferenceException`.
    pub fn call_virtual(
        &mut self,
        method: MemberToken,
        receiver: &Value,
        args: &[Value],
    ) -> Invoked {
        let Some(reentry) = self.reentry.as_mut() else {
            return Invoked::Unevaluable;
        };
        self.called_back = true;
        reentry.call_virtual(method, receiver, args)
    }

    /// Runs `newobj constructor` on `args` (an in-module type's constructor,
    /// interpreted), as `Activator.CreateInstance` makes an object: the new
    /// object, or how the constructor ended.
    pub fn construct(&mut self, constructor: MemberToken, args: &[Value]) -> Invoked {
        let Some(reentry) = self.reentry.as_mut() else {
            return Invoked::Unevaluable;
        };
        self.called_back = true;
        reentry.construct(constructor, args)
    }

    /// Catches an exception a callback threw, as a `catch` inside the modeled
    /// method would (`List.Sort` wraps a comparison's exception in its own):
    /// the `finally` blocks it left inside the callback run now, and the
    /// exception object comes back. `None` when one of them couldn't be run.
    pub fn catch_thrown(&mut self, thrown: Thrown) -> Option<Value> {
        self.reentry.as_mut()?.catch(thrown)
    }

    /// Runs `receiver`'s in-module override of the virtual `method`
    /// (`Object.ToString`, `Object.GetHashCode`, `Object.Equals(object)`) on
    /// `args`, or answers [`Invoked::NoOverride`] when its type has none.
    /// Another method answers [`Invoked::Unevaluable`].
    pub fn call_override(
        &mut self,
        receiver: &Value,
        method: WellKnownMethod,
        args: &[Value],
    ) -> Invoked {
        let Some(reentry) = self.reentry.as_mut() else {
            return Invoked::Unevaluable;
        };
        let invoked = reentry.call_override(receiver, method, args);
        if !matches!(invoked, Invoked::NoOverride) {
            self.called_back = true;
        }
        invoked
    }

    /// The callee's signature as the call site references it.
    pub fn signature(&self) -> Option<MethodSig> {
        self.token.method_sig()
    }

    /// The `index`th type argument of the generic type the callee is declared
    /// on (`TValue` of `Dictionary<string, int>` is index 1).
    pub fn type_arg(&self, index: usize) -> Option<TypeSig> {
        type_arg(self.token, index)
    }

    /// The `index`th type argument the callee is instantiated with, for a
    /// generic method (`T` of `Array.Empty<int>` is index 0).
    pub fn method_type_arg(&self, index: usize) -> Option<TypeSig> {
        method_type_arg(self.token, index)
    }

    /// The instruction before the call (`RuntimeHelpers.InitializeArray` reads
    /// the field its `ldtoken` names).
    pub fn previous(&self) -> Option<&Instruction> {
        self.code.get(self.pc.checked_sub(1)?)
    }

    /// Pops the call's arguments per its signature, the receiver (if any)
    /// first. For a `newobj` there is no receiver on the stack.
    pub fn pop_args(&mut self) -> Vec<Value> {
        let Some(sig) = self.signature() else {
            return Vec::new();
        };
        let receiver = sig.has_this() && !self.token.is_ctor();
        let count = sig.params.len() + usize::from(receiver);
        self.emu.pop_many(count)
    }
}

/// A handler for the BCL members the interpreter can't run: a BCL method has
/// no IL in the module. Each method answers for one kind of use; a handler
/// that wants to change one member and keep the rest passes the others to a
/// [`DefaultIntrinsics`](crate::DefaultIntrinsics).
pub trait Intrinsics {
    /// A `call`/`callvirt` of a catalog method, including a base-constructor
    /// call (`base(...)`) from an in-module type to a BCL constructor.
    fn call(&self, method: WellKnownMethod, call: &mut IntrinsicCall<'_>) -> Intrinsic;

    /// A `newobj` of a catalog constructor.
    fn construct(&self, method: WellKnownMethod, call: &mut IntrinsicCall<'_>) -> Intrinsic;

    /// An `ldsfld` of a catalog static field. There is no stack to apply an
    /// effect to, so [`Intrinsic::Applied`] reads as [`Intrinsic::Unhandled`]:
    /// the field loads as `Unknown`.
    fn static_field(&self, field: WellKnownField) -> Intrinsic;
}

/// The `index`th type argument of the generic type `callee` is declared on.
pub(crate) fn type_arg(callee: &MemberToken, index: usize) -> Option<TypeSig> {
    let MemberToken::MemberRef(r) = callee else {
        return None;
    };
    let arg = r.get().parent_type_args().get(index).cloned();
    arg
}

/// The `index`th type argument the generic method `callee` is instantiated with.
pub(crate) fn method_type_arg(callee: &MemberToken, index: usize) -> Option<TypeSig> {
    let MemberToken::MethodSpec(spec) = callee else {
        return None;
    };
    let arg = spec.get().instantiation.get(index).cloned();
    arg
}
