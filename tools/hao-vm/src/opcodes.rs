//! Opcode classification used by the [interpreter](crate::interp) to decide what
//! it can execute. Keeping the categories here makes the interpretability check
//! declarative and adding opcode support localized.

use hao::dotnet::il::OpCode;

/// Whether `op` pushes/combines values with no side effect or control flow.
///
/// This is not [`OpCode::is_pure`]: it means "the emulator evaluates this on
/// the model stack, locals and args", not "deleting or repeating it can't
/// change the method". So it includes local and argument stores (`stloc`,
/// `starg`), which only change frame state the run tracks, and the throwing
/// arithmetic (`div`, `rem`, the `.ovf` forms), which the run turns into a
/// thrown exception; and it leaves out `ldloca` (an address the interpreter
/// handles itself) and `arglist`, both admitted by the interpretability gate
/// on their own, which `is_pure` counts.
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
/// address) and the `ldind` family and `ldobj` (read through it). Side-effect-free, so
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
            | Ldobj
    )
}

/// Managed-pointer writes (`stind`, `stobj`, `cpobj`): allowed only in the
/// stateful mode, since a `stind` into an array taken from a static mutates
/// global state.
pub(crate) fn is_pointer_write(op: OpCode) -> bool {
    use OpCode::*;
    matches!(
        op,
        Stind_I1
            | Stind_I2
            | Stind_I4
            | Stind_I8
            | Stind_I
            | Stind_R4
            | Stind_R8
            | Stind_Ref
            | Stobj
            | Cpobj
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

/// The opcodes of exception handling: `throw`, `rethrow`, `leave`,
/// `endfinally` and `endfilter`.
pub(crate) fn is_exception_flow(op: OpCode) -> bool {
    use OpCode::*;
    matches!(
        op,
        Throw | Rethrow | Leave | Leave_S | Endfinally | Endfilter
    )
}

/// What the interpreter asks about an opcode on every step it runs, looked
/// up in a table filled in once from the classifications above.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct StepTraits(u8);

impl StepTraits {
    const EMULATED: u8 = 1 << 0;
    const READS_THROUGH_POINTER: u8 = 1 << 1;
    const WRITES_THROUGH_POINTER: u8 = 1 << 2;
    const ACCESSES_BYTES: u8 = 1 << 3;
    const DEREFERENCES: u8 = 1 << 4;

    fn compute(op: OpCode) -> StepTraits {
        let mut bits = 0;
        let mut set = |on: bool, bit: u8| {
            if on {
                bits |= bit;
            }
        };
        set(is_emulated(op), Self::EMULATED);
        set(
            is_pointer_read(op) && !matches!(op, OpCode::Ldelema | OpCode::Ldflda),
            Self::READS_THROUGH_POINTER,
        );
        set(is_pointer_write(op), Self::WRITES_THROUGH_POINTER);
        set(
            crate::raw::Width::of_load(op).is_some() || crate::raw::Width::of_store(op).is_some(),
            Self::ACCESSES_BYTES,
        );
        set(crate::interp::dereferences(op), Self::DEREFERENCES);
        StepTraits(bits)
    }

    /// The traits of `op`.
    pub(crate) fn of(op: OpCode) -> StepTraits {
        static TABLE: std::sync::OnceLock<[StepTraits; 0x200]> = std::sync::OnceLock::new();
        let table = TABLE.get_or_init(|| {
            let mut table = [StepTraits(0); 0x200];
            for value in (0..=0xFFu16).chain(0xFE00..=0xFEFF) {
                if let Some(op) = OpCode::from_repr(value) {
                    table[slot(op)] = StepTraits::compute(op);
                }
            }
            table
        });
        table[slot(op)]
    }

    /// [`is_emulated`].
    pub(crate) fn is_emulated(self) -> bool {
        self.0 & Self::EMULATED != 0
    }

    /// Reads through a pointer on the stack (the `ldind` family, `ldobj`).
    pub(crate) fn reads_through_pointer(self) -> bool {
        self.0 & Self::READS_THROUGH_POINTER != 0
    }

    /// [`is_pointer_write`].
    pub(crate) fn writes_through_pointer(self) -> bool {
        self.0 & Self::WRITES_THROUGH_POINTER != 0
    }

    /// An `ldind`/`stind` of a fixed width, which can read or write raw bytes.
    pub(crate) fn accesses_bytes(self) -> bool {
        self.0 & Self::ACCESSES_BYTES != 0
    }

    /// Dereferences an object or array the runtime checks first.
    pub(crate) fn dereferences(self) -> bool {
        self.0 & Self::DEREFERENCES != 0
    }
}

/// The index of `op` in a table of every opcode: the one-byte opcodes, then
/// the `0xFE`-prefixed ones.
pub(crate) fn slot(op: OpCode) -> usize {
    let value = usize::from(op.value());
    if value < 0x100 {
        value
    } else {
        0x100 + (value & 0xFF)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_table_agrees_with_the_classifications() {
        for op in (0..=0xFFu16)
            .chain(0xFE00..=0xFEFF)
            .filter_map(OpCode::from_repr)
        {
            let traits = StepTraits::of(op);
            assert_eq!(traits, StepTraits::compute(op), "{op}");
            assert_eq!(traits.is_emulated(), is_emulated(op), "{op}");
            assert_eq!(
                traits.writes_through_pointer(),
                is_pointer_write(op),
                "{op}"
            );
        }
        assert!(StepTraits::of(OpCode::Ldfld).dereferences());
        assert!(StepTraits::of(OpCode::Ldind_I4).accesses_bytes());
        assert!(!StepTraits::of(OpCode::Add).dereferences());
    }
}
