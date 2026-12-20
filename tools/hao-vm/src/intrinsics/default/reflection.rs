//! `System.Reflection` intrinsics: the handle lookups `MethodBase.GetMethodFromHandle`
//! and `FieldInfo.GetFieldFromHandle`, and `Assembly`'s resource streams (modeled
//! by the io module, with the other streams). These turn a runtime handle (pushed by a
//! preceding `ldtoken`) back into the member it names. The handle on the stack is
//! `Value::Unknown` (that's all `ldtoken` models), so the actual member is
//! recovered from the `ldtoken` operand, as `runtime_helpers` does for
//! `InitializeArray`; the result is carried as an opaque [`MemberRef`].

use hao::dotnet::il::{Instruction, MemberToken, OpCode, Operand};
use hao::prelude::well_known::{
    FieldInfoMethod, MemberInfoMethod, MethodBaseMethod, WellKnownMethod,
};

use crate::emul::Emulator;
use crate::intrinsics::{DefaultIntrinsics, Intrinsic};
use crate::value::{Native, NativeObject, Value};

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

/// `MethodBase.GetMethodFromHandle` and `FieldInfo.GetFieldFromHandle`, each
/// with an optional declaring-type handle.
pub(super) fn call(
    method: WellKnownMethod,
    emu: &mut Emulator,
    code: &[Instruction],
    pc: usize,
    intrinsics: &DefaultIntrinsics,
) -> Option<Intrinsic> {
    use WellKnownMethod as W;
    // The handle (and, for the generic overload, the declaring-type handle) are
    // on the stack as `Unknown`; the member's own handle was the *first* argument
    // pushed, so its `ldtoken` is `argc` instructions back.
    let argc = match method {
        W::Assembly(_) => return super::io::call(method, emu, intrinsics),
        W::MemberInfo(MemberInfoMethod::GetName) => return super::system::member_name(emu),
        W::MethodBase(MethodBaseMethod::GetMethodFromHandle)
        | W::FieldInfo(FieldInfoMethod::GetFieldFromHandle) => 1,
        W::MethodBase(MethodBaseMethod::GetMethodFromHandleGeneric)
        | W::FieldInfo(FieldInfoMethod::GetFieldFromHandleGeneric) => 2,
        _ => return Some(Intrinsic::Unhandled),
    };
    for _ in 0..argc {
        emu.pop();
    }
    let value = member_before(code, pc, argc)
        .map(|token| Value::Native(Native::new(MemberRef { token })))
        .unwrap_or(Value::Unknown);
    Some(Intrinsic::Value(value))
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
