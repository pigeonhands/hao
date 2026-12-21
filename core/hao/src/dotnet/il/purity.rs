//! Opcodes whose only effect is the value they leave on the stack, for
//! optimizations that delete, duplicate or reorder instructions.
//!
//! ```
//! use hao::dotnet::il::OpCode;
//!
//! assert!(OpCode::Add.is_pure());
//! assert!(!OpCode::Div.is_pure()); // throws on division by zero
//! assert!(!OpCode::Stloc.is_pure()); // writes a local
//! assert!(OpCode::Ldc_I4_S.is_constant_load());
//! assert!(!OpCode::Ldarg_0.is_constant_load());
//! ```

use super::OpCode;

impl OpCode {
    /// Whether this opcode is pure: it has no side effect, cannot throw, and
    /// reads nothing but its stack operands, a local, an argument or an inline
    /// constant. Deleting one whose result is unused, or evaluating it again,
    /// cannot change what the method does.
    ///
    /// The class is exactly:
    /// - `nop`, `dup`, `pop`;
    /// - constant loads ([`is_constant_load`](Self::is_constant_load)):
    ///   `ldnull`, every `ldc.*`, `ldstr`;
    /// - every form of `ldarg`, `ldarga`, `ldloc`, `ldloca`, and `arglist`;
    /// - the non-throwing arithmetic `add`, `sub`, `mul`, `and`, `or`, `xor`,
    ///   `shl`, `shr`, `shr.un`, `neg`, `not`;
    /// - the unchecked conversions `conv.i1`/`i2`/`i4`/`i8`/`i`, `conv.u1`/`u2`/
    ///   `u4`/`u8`/`u`, `conv.r4`/`r8`/`r.un`;
    /// - the comparisons `ceq`, `cgt`, `cgt.un`, `clt`, `clt.un`.
    ///
    /// Not pure: stores (`stloc`, `starg`, `stfld`, …), `div`/`rem` and the
    /// `.ovf` forms and `ckfinite` (they can throw), field, element and pointer
    /// reads (`ldsfld` may run a type initializer, `ldfld` and `ldind.*` can
    /// throw), `ldtoken`/`sizeof` (they load a type), calls, allocation other
    /// than `ldstr`, branches and prefixes.
    ///
    /// The stack effect of a pure opcode is always fixed; read it from
    /// [`stack_behaviour`](Self::stack_behaviour).
    pub fn is_pure(self) -> bool {
        use OpCode::*;
        self.is_constant_load()
            || matches!(
                self,
                Nop | Dup
                    | Pop
                    | Ldarg_0
                    | Ldarg_1
                    | Ldarg_2
                    | Ldarg_3
                    | Ldarg_S
                    | Ldarg
                    | Ldarga_S
                    | Ldarga
                    | Ldloc_0
                    | Ldloc_1
                    | Ldloc_2
                    | Ldloc_3
                    | Ldloc_S
                    | Ldloc
                    | Ldloca_S
                    | Ldloca
                    | Arglist
                    | Add
                    | Sub
                    | Mul
                    | And
                    | Or
                    | Xor
                    | Shl
                    | Shr
                    | Shr_Un
                    | Neg
                    | Not
                    | Conv_I1
                    | Conv_I2
                    | Conv_I4
                    | Conv_I8
                    | Conv_I
                    | Conv_U1
                    | Conv_U2
                    | Conv_U4
                    | Conv_U8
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

    /// Whether this opcode pushes a value fixed by the instruction alone:
    /// `ldnull`, `ldc.i4` in every form, `ldc.i8`, `ldc.r4`, `ldc.r8` or
    /// `ldstr`. Its value is [`Instruction::const_value`](super::Instruction::const_value).
    pub fn is_constant_load(self) -> bool {
        use OpCode::*;
        matches!(
            self,
            Ldnull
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
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dotnet::il::{FlowControl, Instruction, Operand};
    use strum::IntoEnumIterator;

    #[test]
    fn pure_opcodes_have_a_fixed_stack_effect_and_no_control_flow() {
        for opcode in OpCode::iter().filter(|op| op.is_pure()) {
            let behaviour = opcode.stack_behaviour();
            assert!(
                behaviour.pop.is_some() && behaviour.push.is_some(),
                "{opcode}"
            );
            assert_eq!(opcode.flow_control(), FlowControl::Next, "{opcode}");
        }
    }

    #[test]
    fn constant_loads_are_pure_and_have_a_constant() {
        for opcode in OpCode::iter().filter(|op| op.is_constant_load()) {
            assert!(opcode.is_pure(), "{opcode}");
            let operand = match opcode {
                OpCode::Ldc_I4 | OpCode::Ldc_I4_S => Operand::Int32(1),
                OpCode::Ldc_I8 => Operand::Int64(1),
                OpCode::Ldc_R4 => Operand::Float32(1.0),
                OpCode::Ldc_R8 => Operand::Float64(1.0),
                OpCode::Ldstr => Operand::String("s".into()),
                _ => Operand::None,
            };
            assert!(
                Instruction::new(opcode, operand).const_value().is_some(),
                "{opcode}"
            );
        }
    }

    #[test]
    fn every_slot_load_is_pure_but_no_store_is() {
        for opcode in OpCode::iter() {
            let local = Instruction::new(opcode, Operand::Local(0)).local_access();
            let arg = Instruction::new(opcode, Operand::Arg(0)).arg_access();
            if let Some((access, _)) = local.or(arg) {
                assert_eq!(
                    opcode.is_pure(),
                    access != crate::dotnet::il::SlotAccess::Store,
                    "{opcode}"
                );
            }
        }
    }
}
