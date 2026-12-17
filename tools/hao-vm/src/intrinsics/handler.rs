//! The interface the interpreter calls BCL methods through. A run asks its
//! [`Host::intrinsics`](crate::Host::intrinsics) handler about every call,
//! `newobj` and static-field read of a catalog member; the handler answers
//! with an [`Intrinsic`]. [`DefaultIntrinsics`](crate::DefaultIntrinsics) is the
//! built-in handler, and a custom one can handle some members and pass the
//! rest to it.

use hao::dotnet::entries::MemberRefParent;
use hao::dotnet::il::{Instruction, MemberToken};
use hao::dotnet::signature::{MethodSig, TypeSig};
use hao::prelude::well_known::{WellKnownField, WellKnownMethod};

use crate::emul::Emulator;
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
    /// before answering this.
    Unhandled,
    /// Handled, but an argument it needs isn't known: the run is abandoned.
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
        }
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
        let mut args: Vec<Value> = (0..count).map(|_| self.emu.pop()).collect();
        args.reverse();
        args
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
    let r = r.get();
    let MemberRefParent::TypeSpec(spec) = &r.parent else {
        return None;
    };
    let arg = match &spec.get().signature {
        TypeSig::GenericInst { args, .. } => args.get(index).cloned(),
        _ => None,
    };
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
