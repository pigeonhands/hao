//! Function pointers and delegates: `ldftn`/`ldvirtftn`, the `newobj` of a
//! delegate over a pointer, and the calls that go through one (`Invoke` on a
//! delegate, `calli` on a pointer). A call through either runs as a plain
//! `call` of the method it holds, so it reaches whatever a direct call does:
//! an in-module method, an intrinsic, or an unmodeled BCL method. A combined
//! delegate (`Delegate.Combine`, an event's handlers) calls each of its
//! delegates in turn and returns the last one's result.

use hao::dotnet::entries::TypeDefOrRef;
use hao::dotnet::il::{Instruction, MemberToken, OpCode, Operand};
use hao::dotnet::signature::{MethodSig, TypeSig};

use super::{dispatch, Emulator};
use crate::value::{Native, NativeObject, Value};

/// A method's address, from `ldftn` or `ldvirtftn`.
#[derive(Debug, Clone)]
pub struct FunctionPointer {
    /// The method it points to.
    pub method: MemberToken,
}

impl NativeObject for FunctionPointer {
    fn type_name(&self) -> &'static str {
        "IntPtr"
    }
}

/// A delegate: a method and, for an instance method, the object it runs on;
/// after `Delegate.Combine`, the delegates it calls in turn.
#[derive(Debug, Clone)]
pub struct Delegate {
    /// The delegate type it was made as (`System.Action`), when known.
    pub delegate_type: Option<TypeDefOrRef>,
    /// The receiver, or `null` for a static method. A combined delegate's is
    /// its last delegate's, as `Target` reports.
    pub target: Value,
    /// The method it calls: a combined delegate's last delegate's.
    pub method: MemberToken,
    /// For a combined delegate, the single delegates it calls, in order,
    /// each the object `Combine` was given (so `Remove` and
    /// `GetInvocationList` hand back the same references). Empty for a
    /// single delegate.
    pub invocation_list: Vec<Value>,
}

impl Delegate {
    /// A delegate calling `method` on `target`.
    pub fn single(delegate_type: Option<TypeDefOrRef>, target: Value, method: MemberToken) -> Self {
        Delegate {
            delegate_type,
            target,
            method,
            invocation_list: Vec::new(),
        }
    }

    /// Whether it calls more than one method.
    pub fn is_multicast(&self) -> bool {
        !self.invocation_list.is_empty()
    }
}

impl NativeObject for Delegate {
    fn type_name(&self) -> &'static str {
        "Delegate"
    }
}

/// The single delegates `value` (a delegate) calls, in order: itself, for a
/// single delegate.
pub(crate) fn invocation_list(value: &Value) -> Option<Vec<Value>> {
    let list = value.with_native(|d: &Delegate| d.invocation_list.clone())?;
    Some(if list.is_empty() {
        vec![value.clone()]
    } else {
        list
    })
}

/// A delegate's fields, if `value` is one.
pub(crate) fn delegate_of(value: &Value) -> Option<Delegate> {
    value.with_native(|d: &Delegate| d.clone())
}

fn pointer_of(value: &Value) -> Option<MemberToken> {
    value.with_native(|p: &FunctionPointer| p.method.clone())
}

/// `ldftn method`, or `ldvirtftn method` on the object it pops: the pointer
/// to the method, or to the receiver's override of it.
pub(super) fn load_function(insn: &Instruction, emu: &mut Emulator) -> Option<()> {
    let Operand::Token(token) = &insn.operand else {
        return None;
    };
    let method = if insn.opcode == OpCode::Ldvirtftn {
        let receiver = emu.pop();
        match dispatch::resolve(token, &receiver) {
            Some(target) => MemberToken::Method(target),
            None => token.clone(),
        }
    } else {
        token.clone()
    };
    emu.push(Value::Native(Native::new(FunctionPointer { method })));
    Some(())
}

/// `newobj` of a delegate type, whose constructor takes the target and a
/// function pointer: builds the delegate. `None` when `insn` isn't one.
pub(super) fn construct(insn: &Instruction, emu: &mut Emulator) -> Option<()> {
    let Operand::Token(token) = &insn.operand else {
        return None;
    };
    let takes_target_and_pointer = token
        .with_method_sig(|sig| sig.params.as_slice() == [TypeSig::OBJECT, TypeSig::NATIVE_INT])?;
    if !token.is_ctor() || !takes_target_and_pointer {
        return None;
    }
    let method = pointer_of(emu.stack.last()?)?;
    emu.pop();
    let target = emu.pop();
    let delegate = Delegate::single(token.declaring_type(), target, method);
    emu.push(Value::Native(Native::new(delegate)));
    Some(())
}

/// The method a delegate or function pointer calls, and the first argument
/// it passes ahead of the caller's: the delegate's target, for an instance
/// method or a static method closed over its first argument.
pub(super) fn callee(value: &Value) -> Option<(MemberToken, Option<Value>)> {
    if let Some(method) = pointer_of(value) {
        return Some((method, None));
    }
    let delegate = delegate_of(value)?;
    if delegate.is_multicast() {
        return None;
    }
    let has_this = delegate.method.with_method_sig(MethodSig::has_this)?;
    // A static method with a target is closed over its first argument.
    let passes_target = has_this || delegate.target != Value::Null;
    Some((delegate.method, passes_target.then_some(delegate.target)))
}

/// The combined delegate an `Invoke` at `insn` calls, and the number of
/// arguments it takes; `None` when `insn` isn't one.
pub(super) fn multicast_invoke(insn: &Instruction, emu: &Emulator) -> Option<(Value, usize)> {
    if !matches!(insn.opcode, OpCode::Callvirt | OpCode::Call) {
        return None;
    }
    let Operand::Token(token) = &insn.operand else {
        return None;
    };
    let argc = token.with_method_sig(|sig| sig.params.len())?;
    let receiver = emu.stack.get(emu.stack.len().checked_sub(argc + 1)?)?;
    let multicast = receiver.with_native(|d: &Delegate| d.is_multicast())?;
    if !token.name_is("Invoke") {
        return None;
    }
    multicast.then(|| (receiver.clone(), argc))
}

/// A call through a delegate or function pointer, as the `call` of its
/// method it amounts to: the stack is rearranged for that call (the
/// delegate's target as the receiver of an instance method), and the call
/// returned. `None` when `insn` calls through neither.
pub(super) fn redirect(insn: &Instruction, emu: &mut Emulator) -> Option<Instruction> {
    let method = match insn.opcode {
        // `calli`: the pointer is on top, above the arguments.
        OpCode::Calli => {
            let method = pointer_of(emu.stack.last()?)?;
            emu.pop();
            method
        }
        OpCode::Callvirt | OpCode::Call => {
            let Operand::Token(token) = &insn.operand else {
                return None;
            };
            let argc = token.with_method_sig(|sig| sig.params.len())?;
            let receiver = emu.stack.len().checked_sub(argc + 1)?;
            let delegate = delegate_of(&emu.stack[receiver])?;
            if !token.name_is("Invoke") {
                return None;
            }
            // A combined delegate calls each of its delegates in turn.
            if delegate.is_multicast() {
                return None;
            }
            let target_sig = delegate.method.method_sig()?;
            // The target goes in the delegate's place for an instance method,
            // and for a static method closed over its first argument (one
            // parameter more than `Invoke` passes).
            let closed_static = !target_sig.has_this() && target_sig.params.len() == argc + 1;
            if target_sig.has_this() || closed_static {
                emu.stack[receiver] = delegate.target;
            } else {
                emu.stack.remove(receiver);
            }
            delegate.method
        }
        _ => return None,
    };
    Some(Instruction::new(OpCode::Call, Operand::Token(method)))
}
