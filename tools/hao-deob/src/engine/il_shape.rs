//! Small instruction-shape predicates the recognisers share.

use hao::dotnet::il::{Const, Instruction, MemberToken, SlotAccess};
use hao::prelude::well_known::{
    ConstructorInfoMethod, MethodBaseMethod, SystemReflectionType, WellKnownMethod,
};

/// Whether `insn` is `ldc.i4 value`, in any encoding.
pub(crate) fn is_i4(insn: &Instruction, value: i32) -> bool {
    insn.const_value() == Some(Const::I4(value))
}

/// The local `insn` loads (any `ldloc` form).
pub(crate) fn loaded_local(insn: &Instruction) -> Option<u16> {
    match insn.local_access() {
        Some((SlotAccess::Load, local)) => Some(local),
        Some((SlotAccess::Store | SlotAccess::Address, _)) | None => None,
    }
}

/// The local `insn` stores into (any `stloc` form).
pub(crate) fn stored_local(insn: &Instruction) -> Option<u16> {
    match insn.local_access() {
        Some((SlotAccess::Store, local)) => Some(local),
        Some((SlotAccess::Load | SlotAccess::Address, _)) | None => None,
    }
}

/// The argument `insn` loads (any `ldarg` form).
pub(crate) fn loaded_arg(insn: &Instruction) -> Option<u16> {
    match insn.arg_access() {
        Some((SlotAccess::Load, arg)) => Some(arg),
        Some((SlotAccess::Store | SlotAccess::Address, _)) | None => None,
    }
}

/// Whether `callee` is the reflection `Invoke` of a method or constructor, in
/// either overload (the `BindingFlags`-carrying ones pass
/// `DoNotWrapExceptions`).
pub(crate) fn is_reflection_invoke(callee: &MemberToken) -> bool {
    match callee.well_known_method() {
        Some(
            WellKnownMethod::MethodBase(
                MethodBaseMethod::Invoke | MethodBaseMethod::InvokeWithBinder,
            )
            | WellKnownMethod::ConstructorInfo(
                ConstructorInfoMethod::Invoke | ConstructorInfoMethod::InvokeWithBinder,
            ),
        ) => true,
        // `MethodInfo` declares no `Invoke` of its own, but a reference may
        // still name it as the declaring type.
        Some(_) | None => {
            callee.name_is("Invoke")
                && callee.declaring_type().and_then(|t| t.well_known())
                    == Some(SystemReflectionType::MethodInfo.into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hao::dotnet::il::Emitter;
    use hao::dotnet::signature::TypeSig;

    #[test]
    fn slots_and_constants_are_read_in_any_encoding() {
        let body = Emitter::build(|e| {
            for _ in 0..300 {
                e.declare_local(TypeSig::INT32);
            }
            e.ldc_i4(3).stloc(1);
            e.ldc_i4(70000).stloc(299);
            e.ldloc(299).ldarg(2).pop().pop();
            e.ret();
        });
        let code = &body.instructions;
        assert!(is_i4(&code[0], 3) && !is_i4(&code[0], 4));
        assert_eq!(stored_local(&code[1]), Some(1));
        assert!(is_i4(&code[2], 70000));
        assert_eq!(stored_local(&code[3]), Some(299));
        assert_eq!(loaded_local(&code[4]), Some(299));
        assert_eq!(loaded_arg(&code[5]), Some(2));
        assert_eq!(loaded_local(&code[5]), None);
        assert_eq!(stored_local(&code[4]), None);
    }
}
