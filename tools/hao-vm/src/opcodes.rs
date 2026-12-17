//! Opcode classification used by the [interpreter](crate::interp) to decide what
//! it can execute. Keeping the categories here makes the interpretability check
//! declarative and adding opcode support localized.

use hao::dotnet::il::OpCode;

/// Opcodes the VM doesn't model yet. C# emits them, so they are wanted:
/// `constrained.` calls, `ref T` reads and writes (`ldobj`/`stobj`/`cpobj`),
/// a pointer into a box (`unbox`) and raw memory (`localloc`, `cpblk`,
/// `initblk`). A pattern, for `match` arms and `matches!`.
macro_rules! not_yet_modeled {
    () => {
        ::hao::dotnet::il::OpCode::Constrained
            | ::hao::dotnet::il::OpCode::Ldobj
            | ::hao::dotnet::il::OpCode::Stobj
            | ::hao::dotnet::il::OpCode::Cpobj
            | ::hao::dotnet::il::OpCode::Unbox
            | ::hao::dotnet::il::OpCode::Localloc
            | ::hao::dotnet::il::OpCode::Cpblk
            | ::hao::dotnet::il::OpCode::Initblk
    };
}
pub(crate) use not_yet_modeled;

/// Whether `op` pushes/combines values with no side effect or control flow.
pub(crate) fn is_value(op: OpCode) -> bool {
    use OpCode::*;
    matches!(
        op,
        Nop | Dup
            | Pop
            | Ldnull
            | Ldc_I4_M1
            | Ldc_I4_0
            | Ldc_I4_1
            | Ldc_I4_2
            | Ldc_I4_3
            | Ldc_I4_4
            | Ldc_I4_5
            | Ldc_I4_6
            | Ldc_I4_7
            | Ldc_I4_8
            | Ldc_I4_S
            | Ldc_I4
            | Ldc_I8
            | Ldc_R4
            | Ldc_R8
            | Ldstr
            | Ldarg_0
            | Ldarg_1
            | Ldarg_2
            | Ldarg_3
            | Ldarg
            | Ldarg_S
            | Starg
            | Starg_S
            | Ldarga
            | Ldarga_S
            | Ldloc_0
            | Ldloc_1
            | Ldloc_2
            | Ldloc_3
            | Ldloc
            | Ldloc_S
            | Stloc_0
            | Stloc_1
            | Stloc_2
            | Stloc_3
            | Stloc
            | Stloc_S
            | Add
            | Sub
            | Mul
            | Div
            | Div_Un
            | Rem
            | Rem_Un
            | And
            | Or
            | Xor
            | Shl
            | Shr
            | Shr_Un
            | Neg
            | Not
            | Add_Ovf
            | Add_Ovf_Un
            | Sub_Ovf
            | Sub_Ovf_Un
            | Mul_Ovf
            | Mul_Ovf_Un
            | Conv_I1
            | Conv_U1
            | Conv_I2
            | Conv_U2
            | Conv_I4
            | Conv_U4
            | Conv_I8
            | Conv_U8
            | Conv_I
            | Conv_U
            | Conv_R4
            | Conv_R8
            | Conv_R_Un
            | Ceq
            | Cgt
            | Cgt_Un
            | Clt
            | Clt_Un
    )
}

/// Single-dimension array opcodes the emulator models concretely. `ldelema` is a
/// pointer read ([`is_pointer_read`]), handled separately.
pub(crate) fn is_array(op: OpCode) -> bool {
    use OpCode::*;
    matches!(
        op,
        Newarr
            | Ldlen
            | Ldelem_I1
            | Ldelem_U1
            | Ldelem_I2
            | Ldelem_U2
            | Ldelem_I4
            | Ldelem_U4
            | Ldelem_I8
            | Ldelem_I
            | Ldelem_R4
            | Ldelem_R8
            | Ldelem_Ref
            | Ldelem
            | Stelem_I1
            | Stelem_I2
            | Stelem_I4
            | Stelem_I8
            | Stelem_I
            | Stelem_R4
            | Stelem_R8
            | Stelem_Ref
            | Stelem
    )
}

/// Conditional and unconditional branches (and `switch`).
pub(crate) fn is_branch(op: OpCode) -> bool {
    use OpCode::*;
    matches!(
        op,
        Br | Br_S
            | Brtrue
            | Brtrue_S
            | Brfalse
            | Brfalse_S
            | Beq
            | Beq_S
            | Bne_Un
            | Bne_Un_S
            | Bge
            | Bge_S
            | Bge_Un
            | Bge_Un_S
            | Bgt
            | Bgt_S
            | Bgt_Un
            | Bgt_Un_S
            | Ble
            | Ble_S
            | Ble_Un
            | Ble_Un_S
            | Blt
            | Blt_S
            | Blt_Un
            | Blt_Un_S
            | Switch
    )
}

/// Managed-pointer reads: `ldelema`/`ldflda` (take an element's or field's
/// address) and the `ldind` family (read through it). Side-effect-free, so
/// allowed in both modes.
pub(crate) fn is_pointer_read(op: OpCode) -> bool {
    use OpCode::*;
    matches!(
        op,
        Ldelema
            | Ldflda
            | Ldind_I1
            | Ldind_U1
            | Ldind_I2
            | Ldind_U2
            | Ldind_I4
            | Ldind_U4
            | Ldind_I8
            | Ldind_I
            | Ldind_R4
            | Ldind_R8
            | Ldind_Ref
    )
}

/// Managed-pointer writes (`stind`): allowed only in the stateful mode, since a
/// `stind` into an array taken from a static mutates global state.
pub(crate) fn is_pointer_write(op: OpCode) -> bool {
    use OpCode::*;
    matches!(
        op,
        Stind_I1 | Stind_I2 | Stind_I4 | Stind_I8 | Stind_I | Stind_R4 | Stind_R8 | Stind_Ref
    )
}

/// Whether the emulator models `op`'s semantics faithfully (not just its stack
/// effect): the value, array and pointer classes above, plus the checked
/// conversions (an out-of-range source yields `Unknown` rather than a value).
pub(crate) fn is_emulated(op: OpCode) -> bool {
    is_value(op)
        || is_array(op)
        || is_pointer_read(op)
        || is_pointer_write(op)
        || is_checked_conversion(op)
}

/// The checked conversions `conv.ovf.*`: an out-of-range source throws
/// `OverflowException`.
pub(crate) fn is_checked_conversion(op: OpCode) -> bool {
    use OpCode::*;
    matches!(
        op,
        Conv_Ovf_I1
            | Conv_Ovf_I1_Un
            | Conv_Ovf_U1
            | Conv_Ovf_U1_Un
            | Conv_Ovf_I2
            | Conv_Ovf_I2_Un
            | Conv_Ovf_U2
            | Conv_Ovf_U2_Un
            | Conv_Ovf_I4
            | Conv_Ovf_I4_Un
            | Conv_Ovf_U4
            | Conv_Ovf_U4_Un
            | Conv_Ovf_I8
            | Conv_Ovf_I8_Un
            | Conv_Ovf_U8
            | Conv_Ovf_U8_Un
            | Conv_Ovf_I
            | Conv_Ovf_I_Un
            | Conv_Ovf_U
            | Conv_Ovf_U_Un
    )
}

/// Integer operations that throw on some operands: division and remainder
/// (`DivideByZeroException`, or `OverflowException` for `MIN / -1`) and the
/// checked arithmetic and conversions (`OverflowException`).
pub(crate) fn can_fault(op: OpCode) -> bool {
    use OpCode::*;
    is_checked_conversion(op)
        || matches!(
            op,
            Div | Div_Un
                | Rem
                | Rem_Un
                | Add_Ovf
                | Add_Ovf_Un
                | Sub_Ovf
                | Sub_Ovf_Un
                | Mul_Ovf
                | Mul_Ovf_Un
        )
}

/// The opcodes of exception handling: `throw`, `rethrow`, `leave`,
/// `endfinally` and `endfilter`.
pub(crate) fn is_exception_flow(op: OpCode) -> bool {
    use OpCode::*;
    matches!(
        op,
        Throw | Rethrow | Leave | Leave_S | Endfinally | Endfilter
    )
}
