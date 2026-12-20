//! Function pointers and delegates: `ldftn`/`ldvirtftn`, the `newobj` of a
//! delegate over a pointer, and the calls that go through one (`Invoke` on a
//! delegate, `calli` on a pointer). A call through either runs as a plain
//! `call` of the method it holds, so it reaches whatever a direct call does:
//! an in-module method, an intrinsic, or an unmodeled BCL method.

use hao::dotnet::il::{Instruction, MemberToken, OpCode, Operand};
use hao::dotnet::signature::TypeSig;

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

/// A delegate: a method and, for an instance method, the object it runs on.
#[derive(Debug, Clone)]
pub struct Delegate {
    /// The receiver, or `null` for a static method.
    pub target: Value,
    /// The method it calls.
    pub method: MemberToken,
}

impl NativeObject for Delegate {
    fn type_name(&self) -> &'static str {
        "Delegate"
    }
}

fn pointer_of(value: &Value) -> Option<MemberToken> {
    value.with_native(|p: &FunctionPointer| p.method.clone())
}

fn delegate_of(value: &Value) -> Option<Delegate> {
    value.with_native(|d: &Delegate| d.clone())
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
    let params = &token.method_sig()?.params;
    if !token.is_ctor() || params.as_slice() != [TypeSig::OBJECT, TypeSig::NATIVE_INT] {
        return None;
    }
    let method = pointer_of(emu.stack.last()?)?;
    emu.pop();
    let target = emu.pop();
    emu.push(Value::Native(Native::new(Delegate { target, method })));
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
    let has_this = delegate.method.method_sig()?.has_this();
    // A static method with a target is closed over its first argument.
    let passes_target = has_this || delegate.target != Value::Null;
    Some((delegate.method, passes_target.then_some(delegate.target)))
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
            if token.name() != "Invoke" {
                return None;
            }
            let argc = token.method_sig()?.params.len();
            let receiver = emu.stack.len().checked_sub(argc + 1)?;
            let delegate = delegate_of(&emu.stack[receiver])?;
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
