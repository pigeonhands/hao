//! `System.Reflection` handle intrinsics: `MethodBase.GetMethodFromHandle` and
//! `FieldInfo.GetFieldFromHandle`. These turn a runtime handle (pushed by a
//! preceding `ldtoken`) back into the member it names. The handle on the stack is
//! `Value::Unknown` (that's all `ldtoken` models), so the actual member is
//! recovered from the `ldtoken` operand, as `runtime_helpers` does for
//! `InitializeArray`; the result is carried as an opaque [`MemberRef`].

use hao::dotnet::il::{Instruction, MemberToken, OpCode, Operand};
use hao::prelude::well_known::{FieldInfoMethod, MethodBaseMethod};

use crate::emul::Emulator;
use crate::value::{Native, NativeObject, Value};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Op {
    /// `MethodBase.GetMethodFromHandle(RuntimeMethodHandle)`.
    MethodFromHandle,
    /// `MethodBase.GetMethodFromHandle(RuntimeMethodHandle, RuntimeTypeHandle)`.
    MethodFromHandleGeneric,
    /// `FieldInfo.GetFieldFromHandle(RuntimeFieldHandle)`.
    FieldFromHandle,
    /// `FieldInfo.GetFieldFromHandle(RuntimeFieldHandle, RuntimeTypeHandle)`.
    FieldFromHandleGeneric,
}

/// An opaque reference to a resolved reflection member (a `MethodBase`/`FieldInfo`
/// recovered from its handle). Carries the member token so a later consumer can
/// use it; it models no virtual methods yet.
#[derive(Debug)]
pub(crate) struct MemberRef {
    #[allow(dead_code)]
    pub(crate) token: MemberToken,
}

impl NativeObject for MemberRef {
    fn type_name(&self) -> &'static str {
        "MemberInfo"
    }
}

pub(super) fn recognize_methodbase(m: MethodBaseMethod) -> Option<Op> {
    match m {
        MethodBaseMethod::GetMethodFromHandle => Some(Op::MethodFromHandle),
        MethodBaseMethod::GetMethodFromHandleGeneric => Some(Op::MethodFromHandleGeneric),
        _ => None,
    }
}

pub(super) fn recognize_fieldinfo(m: FieldInfoMethod) -> Option<Op> {
    match m {
        FieldInfoMethod::GetFieldFromHandle => Some(Op::FieldFromHandle),
        FieldInfoMethod::GetFieldFromHandleGeneric => Some(Op::FieldFromHandleGeneric),
        _ => None,
    }
}

pub(super) fn apply(op: Op, emu: &mut Emulator, code: &[Instruction], pc: usize) -> Option<()> {
    // The handle (and, for the generic overload, the declaring-type handle) are
    // on the stack as `Unknown`; the member's own handle was the *first* argument
    // pushed, so its `ldtoken` is `argc` instructions back.
    let argc = match op {
        Op::MethodFromHandle | Op::FieldFromHandle => 1,
        Op::MethodFromHandleGeneric | Op::FieldFromHandleGeneric => 2,
    };
    for _ in 0..argc {
        emu.pop();
    }
    let value = member_before(code, pc, argc)
        .map(|token| Value::Native(Native::new(MemberRef { token })))
        .unwrap_or(Value::Unknown);
    emu.push(value);
    Some(())
}

/// The member named by the `ldtoken` `back` instructions before `pc` (the first
/// argument's push), if that instruction is a method/field `ldtoken`.
fn member_before(code: &[Instruction], pc: usize, back: usize) -> Option<MemberToken> {
    let prev = code.get(pc.checked_sub(back)?)?;
    if prev.opcode != OpCode::Ldtoken {
        return None;
    }
    match &prev.operand {
        Operand::Token(tok @ (MemberToken::Method(_) | MemberToken::Field(_))) => Some(tok.clone()),
        _ => None,
    }
}
