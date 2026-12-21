//! Which local variable or argument an instruction touches, whatever its
//! encoding: `ldloc.2`, `ldloc.s 2` and `ldloc 2` all load local 2.
//!
//! ```
//! use hao::dotnet::il::{Instruction, OpCode, Operand, SlotAccess};
//!
//! assert_eq!(
//!     Instruction::simple(OpCode::Stloc_1).local_access(),
//!     Some((SlotAccess::Store, 1))
//! );
//! assert_eq!(
//!     Instruction::new(OpCode::Ldarga_S, Operand::Arg(4)).arg_access(),
//!     Some((SlotAccess::Address, 4))
//! );
//! assert_eq!(Instruction::simple(OpCode::Add).local_access(), None);
//! ```

use super::{Instruction, OpCode, Operand};

/// How an instruction uses a local variable or argument slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
#[cfg_attr(feature = "reflect", repr(C))]
pub enum SlotAccess {
    /// Pushes the slot's value (`ldloc`, `ldarg`).
    Load,
    /// Pops a value into the slot (`stloc`, `starg`).
    Store,
    /// Pushes the slot's address (`ldloca`, `ldarga`), through which it may
    /// be both read and written.
    Address,
}

impl Instruction {
    /// The local variable this instruction loads, stores or takes the address
    /// of, in any encoding (`ldloc.0`–`ldloc.3`, `ldloc.s`, `ldloc`, the same
    /// for `stloc`, and `ldloca.s`/`ldloca`). `None` for every other
    /// instruction, and for a local opcode whose operand is not a
    /// [`Operand::Local`].
    pub fn local_access(&self) -> Option<(SlotAccess, u16)> {
        use OpCode::*;
        let implied = match self.opcode {
            Ldloc_0 => Some((SlotAccess::Load, 0)),
            Ldloc_1 => Some((SlotAccess::Load, 1)),
            Ldloc_2 => Some((SlotAccess::Load, 2)),
            Ldloc_3 => Some((SlotAccess::Load, 3)),
            Stloc_0 => Some((SlotAccess::Store, 0)),
            Stloc_1 => Some((SlotAccess::Store, 1)),
            Stloc_2 => Some((SlotAccess::Store, 2)),
            Stloc_3 => Some((SlotAccess::Store, 3)),
            _ => None,
        };
        if implied.is_some() {
            return implied;
        }
        let access = match self.opcode {
            Ldloc | Ldloc_S => SlotAccess::Load,
            Stloc | Stloc_S => SlotAccess::Store,
            Ldloca | Ldloca_S => SlotAccess::Address,
            _ => return None,
        };
        match self.operand {
            Operand::Local(index) => Some((access, index)),
            _ => None,
        }
    }

    /// The argument this instruction loads, stores or takes the address of,
    /// in any encoding (`ldarg.0`–`ldarg.3`, `ldarg.s`, `ldarg`, `starg.s`,
    /// `starg`, `ldarga.s`, `ldarga`). Argument 0 is `this` in an instance
    /// method. `None` for every other instruction, and for an argument opcode
    /// whose operand is not an [`Operand::Arg`].
    pub fn arg_access(&self) -> Option<(SlotAccess, u16)> {
        use OpCode::*;
        let implied = match self.opcode {
            Ldarg_0 => Some((SlotAccess::Load, 0)),
            Ldarg_1 => Some((SlotAccess::Load, 1)),
            Ldarg_2 => Some((SlotAccess::Load, 2)),
            Ldarg_3 => Some((SlotAccess::Load, 3)),
            _ => None,
        };
        if implied.is_some() {
            return implied;
        }
        let access = match self.opcode {
            Ldarg | Ldarg_S => SlotAccess::Load,
            Starg | Starg_S => SlotAccess::Store,
            Ldarga | Ldarga_S => SlotAccess::Address,
            _ => return None,
        };
        match self.operand {
            Operand::Arg(index) => Some((access, index)),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use strum::IntoEnumIterator;

    #[test]
    fn every_encoding_decodes_to_the_general_form() {
        for opcode in OpCode::iter() {
            for operand in [Operand::None, Operand::Local(7), Operand::Arg(7)] {
                let instruction = Instruction::new(opcode, operand.clone());
                let mut general = instruction.clone();
                general.simplify_macro();
                // A macro form implies its operand; the general form spells it out.
                let expected_local = match (general.opcode, &general.operand) {
                    (OpCode::Ldloc, Operand::Local(i)) => Some((SlotAccess::Load, *i)),
                    (OpCode::Stloc, Operand::Local(i)) => Some((SlotAccess::Store, *i)),
                    (OpCode::Ldloca, Operand::Local(i)) => Some((SlotAccess::Address, *i)),
                    _ => None,
                };
                let expected_arg = match (general.opcode, &general.operand) {
                    (OpCode::Ldarg, Operand::Arg(i)) => Some((SlotAccess::Load, *i)),
                    (OpCode::Starg, Operand::Arg(i)) => Some((SlotAccess::Store, *i)),
                    (OpCode::Ldarga, Operand::Arg(i)) => Some((SlotAccess::Address, *i)),
                    _ => None,
                };
                assert_eq!(
                    instruction.local_access(),
                    expected_local,
                    "{instruction:?}"
                );
                assert_eq!(instruction.arg_access(), expected_arg, "{instruction:?}");
            }
        }
    }

    #[test]
    fn short_and_long_forms_agree() {
        for index in [0u16, 3, 4, 255, 256] {
            assert_eq!(
                Instruction::ldloc(index).local_access(),
                Some((SlotAccess::Load, index))
            );
            assert_eq!(
                Instruction::stloc(index).local_access(),
                Some((SlotAccess::Store, index))
            );
            assert_eq!(
                Instruction::ldarg(index).arg_access(),
                Some((SlotAccess::Load, index))
            );
            assert_eq!(Instruction::ldarg(index).local_access(), None);
        }
    }
}
