//! What evaluating a method can read: the in-module methods its body reaches.
//!
//! The interpreter runs a call by entering the callee, so the value of an
//! evaluation is a function of the arguments and of every body it may enter.
//! [`Reachable::from`] collects those bodies' methods, which is what a cached
//! evaluation has to be checked against.

use std::collections::HashSet;

use hao::dotnet::entries::{Entry, Method};
use hao::dotnet::il::{Instruction, MemberToken, OpCode, Operand};

use crate::engine::interp;

/// How many methods [`Reachable::from`] follows before giving up: a decoder
/// reaches a handful, and a method reaching more is application code.
const REACHABLE_LIMIT: usize = 64;

/// The in-module methods an evaluation may enter.
pub(crate) struct Reachable {
    /// Every method named by the root's body or by the body of another of
    /// these, the root included.
    pub(crate) methods: HashSet<Entry<Method>>,
    /// Whether some reached body makes a call that isn't tied to the method it
    /// names: a virtual or indirect call, or an external call that may call
    /// back. Such a call may enter an in-module virtual method outside
    /// [`methods`](Self::methods).
    pub(crate) may_dispatch: bool,
    /// Whether some reached body may create or name an in-module object or
    /// struct, the only receivers a call can dispatch to in-module code on.
    pub(crate) names_module_types: bool,
    /// Whether some reached body invokes a delegate: the method it enters is
    /// whichever one the delegate was made from, which may be none of
    /// [`methods`](Self::methods) when the delegate comes from a static.
    pub(crate) invokes_delegate: bool,
}

impl Reachable {
    /// Collects what evaluating `root` may enter, or `None` past
    /// [`REACHABLE_LIMIT`] methods.
    #[allow(clippy::mutable_key_type)] // Entry hashes by pointer identity.
    pub(crate) fn from(root: &Entry<Method>) -> Option<Self> {
        let mut reachable = Reachable {
            methods: HashSet::from([root.clone()]),
            may_dispatch: false,
            names_module_types: false,
            invokes_delegate: false,
        };
        let mut pending = vec![root.clone()];
        while let Some(method) = pending.pop() {
            if reachable.methods.len() > REACHABLE_LIMIT {
                return None;
            }
            let method = method.get();
            let Some(body) = method.body.as_ref() else {
                continue;
            };
            for instruction in &body.instructions {
                if let Some(callee) = reachable.note(instruction) {
                    if reachable.methods.insert(callee.clone()) {
                        pending.push(callee);
                    }
                }
            }
        }
        Some(reachable)
    }

    /// Whether the evaluation may enter a method [`methods`](Self::methods)
    /// doesn't hold: an in-module virtual method, chosen by the run-time type
    /// of a receiver the reached bodies can create or name.
    pub(crate) fn may_enter_unnamed_methods(&self) -> bool {
        self.may_dispatch && self.names_module_types
    }

    /// Records what `instruction` may enter, returning the method it names.
    fn note(&mut self, instruction: &Instruction) -> Option<Entry<Method>> {
        self.may_dispatch |= matches!(
            instruction.opcode,
            OpCode::Callvirt | OpCode::Ldvirtftn | OpCode::Calli | OpCode::Constrained
        );
        let Operand::Token(token) = &instruction.operand else {
            return None;
        };
        let callee = interp::callee_method(token);
        if matches!(instruction.opcode, OpCode::Call | OpCode::Callvirt) {
            self.invokes_delegate |= match &callee {
                Some(callee) => is_delegate_method(callee),
                // A delegate type of another assembly: its `Invoke` is the
                // runtime's name for the call.
                None => instruction.opcode == OpCode::Callvirt && token.name() == "Invoke",
            };
        }
        match token {
            MemberToken::TypeDef(_) | MemberToken::TypeSpec(_) => self.names_module_types = true,
            MemberToken::Method(_) | MemberToken::MemberRef(_) | MemberToken::MethodSpec(_) => {
                if callee.is_none() {
                    self.may_dispatch = true;
                }
                // A generic instantiation may name an in-module type argument.
                self.names_module_types |= instruction.opcode == OpCode::Newobj && callee.is_some()
                    || matches!(token, MemberToken::MethodSpec(_));
            }
            MemberToken::Field(_) | MemberToken::TypeRef(_) => {}
        }
        callee
    }
}

/// Whether `method` is one the runtime implements on an in-module delegate
/// type (`Invoke`, `BeginInvoke`, …).
fn is_delegate_method(method: &Entry<Method>) -> bool {
    let method = method.get();
    method.body.is_none()
        && method
            .declaring_type
            .upgrade()
            .is_some_and(|owner| owner.get().is_delegate())
}

/// The static in-module method with a body that `instruction` calls directly:
/// what call inlining may evaluate.
pub(crate) fn called_static_method(instruction: &Instruction) -> Option<&Entry<Method>> {
    if !matches!(instruction.opcode, OpCode::Call | OpCode::Callvirt) {
        return None;
    }
    match &instruction.operand {
        Operand::Token(MemberToken::Method(callee)) => {
            let method = callee.get();
            (method.is_static() && method.body.is_some()).then_some(callee)
        }
        _ => None,
    }
}

/// Whether `method`'s body is one the stateless interpreter runs.
pub(crate) fn is_evaluable(method: &Entry<Method>) -> bool {
    method
        .get()
        .body
        .as_ref()
        .is_some_and(interp::is_interpretable)
}
