//! Recognising the interpreter's helper methods by the shape of their bodies.

use super::classify::*;
use crate::engine::vm::{classify_elem, is_i4, loaded_arg, sig_is_object, ElemKind};
use crate::prelude::*;
use hao::dotnet::entries::{Entry, Method, TypeDef};
use hao::dotnet::signature::TypeSig;
use hao::prelude::well_known::{
    ConstructorInfoMethod, FieldInfoMethod, MethodBaseMethod, SystemReflectionType, SystemType,
    WellKnown, WellKnownMethod,
};

/// Resolves a call instruction to the interpreter helper it invokes, by the
/// **shape** of that helper's body. `None` for non-calls and unrecognized calls.
pub(super) fn helper_of(insn: &Instruction, haovm: &Entry<TypeDef>) -> Option<Helper> {
    let MemberToken::Method(entry) = insn.callee()? else {
        return None;
    };
    // Only the interpreter's own methods are helpers.
    let md = entry.get();
    if !declared_in(&md, haovm) {
        return None;
    }
    classify_helper(&md)
}

/// Whether method `md` is declared on the interpreter type `haovm`.
pub(super) fn declared_in(md: &Method, haovm: &Entry<TypeDef>) -> bool {
    md.declaring_type.upgrade().is_some_and(|t| &t == haovm)
}

/// Classifies an interpreter helper by its body shape.
pub(super) fn classify_helper(md: &Method) -> Option<Helper> {
    let body = md.body.as_ref()?;
    let instrs = &body.instructions;

    let has_isinst = instrs.iter().any(|i| i.opcode == OpCode::Isinst);
    let has_stelem_ref = instrs.iter().any(|i| i.opcode == OpCode::Stelem_Ref);
    let has_ldelem_ref = instrs.iter().any(|i| i.opcode == OpCode::Ldelem_Ref);
    let ldelem_u1 = instrs
        .iter()
        .filter(|i| i.opcode == OpCode::Ldelem_U1)
        .count();
    let has_ldnull = instrs.iter().any(|i| i.opcode == OpCode::Ldnull);

    // Reflection anchors (unstrippable BCL).
    for i in instrs {
        let Some(callee) = i.callee() else {
            continue;
        };
        if let Some(wk) = callee.well_known_method() {
            match wk {
                WellKnownMethod::FieldInfo(FieldInfoMethod::GetValue) => {
                    return Some(Helper::FieldGet {
                        is_static: has_ldnull,
                    })
                }
                WellKnownMethod::FieldInfo(FieldInfoMethod::SetValue) => {
                    return Some(Helper::FieldSet {
                        is_static: has_ldnull,
                    })
                }
                // Either overload: the `BindingFlags`-carrying ones pass
                // `DoNotWrapExceptions`.
                WellKnownMethod::MethodBase(
                    MethodBaseMethod::Invoke | MethodBaseMethod::InvokeWithBinder,
                )
                | WellKnownMethod::ConstructorInfo(
                    ConstructorInfoMethod::Invoke | ConstructorInfoMethod::InvokeWithBinder,
                ) => return Some(Helper::Invoke),
                _ => {}
            }
        }
        // `MethodInfo` declares no `Invoke` of its own, but a reference may
        // still name it as the declaring type.
        if callee.name_is("Invoke")
            && callee.declaring_type().and_then(|t| t.well_known())
                == Some(SystemReflectionType::MethodInfo.into())
        {
            return Some(Helper::Invoke);
        }
    }

    // A byte reader: assembles `ldelem.u1`s out of the static `Code` blob.
    if ldelem_u1 > 0 && loads_static_array(instrs, ElemKind::Byte) {
        return Some(Helper::Reader(ldelem_u1 as u8));
    }

    // An ALU helper: `isinst` type dispatch applying a characteristic CIL op.
    if has_isinst {
        if let Some(op) = extract_alu_op(instrs) {
            return Some(Helper::Alu(op));
        }
        // `isinst` but no characteristic op: a popped-boolean condition.
        if returns_zero_one(instrs) {
            return Some(Helper::PopBool);
        }
    }

    // Loads a string from the static `string[]` table.
    if has_ldelem_ref && loads_static_array(instrs, ElemKind::Str) {
        return Some(Helper::LoadStr);
    }

    // Operand-stack push: `stelem.ref` into the `object[]` stack.
    if has_stelem_ref && loads_operand_stack(md, instrs) {
        return Some(match boxed_prim(instrs) {
            Some(p) => Helper::PushBoxed(p),
            None => Helper::Push,
        });
    }

    // Operand-stack pop: `ldelem.ref` out of the `object[]` stack.
    if has_ldelem_ref && loads_operand_stack(md, instrs) {
        let unboxes = instrs.iter().any(|i| i.opcode == OpCode::Unbox_Any);
        return Some(if unboxes { Helper::PopI4 } else { Helper::Pop });
    }

    Some(Helper::Other)
}

/// Extracts an ALU helper's characteristic op by an ordered scan of its
/// comparison/arithmetic/convert opcodes, treating a `ldc.i4.0; ceq` pair as a
/// negation marker (not a real compare). A uniform op is [`AluOp::Op`]; a negated
/// compare yields [`AluOp::NegCmp`]`(int_op, float_op)` — the paths emit in a
/// fixed Int, Long, Double, Single order, so the first retained op is the integer
/// op and the last is the float op.
pub(super) fn extract_alu_op(instrs: &[Instruction]) -> Option<AluOp> {
    let mut ops: Vec<OpCode> = Vec::new();
    let mut negated = false;
    for (k, i) in instrs.iter().enumerate() {
        if i.opcode == OpCode::Ceq && k > 0 && is_i4(&instrs[k - 1], 0) {
            negated = true; // the `== 0` of a negated compare, not a real op
            continue;
        }
        if is_characteristic_op(i.opcode) {
            ops.push(i.opcode);
        }
    }
    if ops.is_empty() {
        return None;
    }
    if negated {
        Some(AluOp::NegCmp(ops[0], *ops.last().unwrap()))
    } else {
        // A real ALU helper applies the same op on every path.
        ops.iter()
            .all(|o| *o == ops[0])
            .then_some(AluOp::Op(ops[0]))
    }
}

/// Whether `op` is one of the arithmetic / bitwise / shift / compare / convert
/// opcodes an ALU helper applies as its characteristic operation.
pub(super) fn is_characteristic_op(op: OpCode) -> bool {
    matches!(
        op,
        OpCode::Add
            | OpCode::Sub
            | OpCode::Mul
            | OpCode::Div
            | OpCode::Div_Un
            | OpCode::Rem
            | OpCode::Rem_Un
            | OpCode::And
            | OpCode::Or
            | OpCode::Xor
            | OpCode::Shl
            | OpCode::Shr
            | OpCode::Shr_Un
            | OpCode::Neg
            | OpCode::Not
            | OpCode::Conv_I4
            | OpCode::Conv_I8
            | OpCode::Conv_U4
            | OpCode::Conv_U8
            | OpCode::Conv_U1
            | OpCode::Conv_U2
            | OpCode::Conv_R4
            | OpCode::Conv_R8
            | OpCode::Conv_R_Un
            | OpCode::Ceq
            | OpCode::Cgt
            | OpCode::Cgt_Un
            | OpCode::Clt
            | OpCode::Clt_Un
    )
}

/// Whether a helper body returns only the literals 0 and 1 (a boolean reducer —
/// the popped-condition helper).
pub(super) fn returns_zero_one(instrs: &[Instruction]) -> bool {
    instrs.iter().any(|i| is_i4(i, 0)) && instrs.iter().any(|i| is_i4(i, 1))
}

/// The primitive type a `box` in the body targets, if it is a VM constant width
/// (`Int32`/`Int64`/`Single`/`Double`).
pub(super) fn boxed_prim(instrs: &[Instruction]) -> Option<SystemType> {
    instrs.iter().find_map(|i| {
        if i.opcode != OpCode::Box {
            return None;
        }
        let Operand::Token(t) = &i.operand else {
            return None;
        };
        match t.as_type()?.well_known()? {
            WellKnown::System(
                p @ (SystemType::Int32
                | SystemType::Int64
                | SystemType::Single
                | SystemType::Double),
            ) => Some(p),
            _ => None,
        }
    })
}

/// Whether the body loads a static array field whose element type classifies as
/// `kind` (e.g. `byte[]` for the code blob, `string[]` for the string table).
pub(super) fn loads_static_array(instrs: &[Instruction], kind: ElemKind) -> bool {
    instrs
        .iter()
        .any(|i| static_array_elem(i).is_some_and(|k| k == kind))
}

/// Whether the helper `md` loads the operand stack: a static `object[]` field,
/// or an `object[]` parameter.
pub(super) fn loads_operand_stack(md: &Method, instrs: &[Instruction]) -> bool {
    instrs.iter().any(|insn| {
        let parameter = loaded_arg(insn).and_then(|arg| md.signature.params.get(arg as usize));
        static_object_array(insn) || parameter.is_some_and(is_object_array)
    })
}

/// Whether `ty` is `object[]`.
pub(super) fn is_object_array(ty: &TypeSig) -> bool {
    matches!(ty, TypeSig::SzArray(elem) if sig_is_object(elem))
}

/// The [`ElemKind`] of the static array field an `ldsfld` loads, if any.
pub(super) fn static_array_elem(insn: &Instruction) -> Option<ElemKind> {
    let MemberToken::Field(f) = sfld_field(insn)? else {
        return None;
    };
    let fd = f.get();
    let TypeSig::SzArray(elem) = &fd.signature.ty else {
        return None;
    };
    Some(classify_elem(elem))
}

/// Whether an `ldsfld` loads a static `object[]` field.
pub(super) fn static_object_array(insn: &Instruction) -> bool {
    let Some(MemberToken::Field(f)) = sfld_field(insn) else {
        return false;
    };
    is_object_array(&f.get().signature.ty)
}

/// The field token of an `ldsfld`, if `insn` is one.
pub(super) fn sfld_field(insn: &Instruction) -> Option<&MemberToken> {
    if insn.opcode != OpCode::Ldsfld {
        return None;
    }
    match &insn.operand {
        Operand::Token(t) => Some(t),
        _ => None,
    }
}
