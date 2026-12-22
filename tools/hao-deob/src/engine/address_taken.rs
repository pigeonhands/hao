//! Locals and arguments whose address a method takes.
//!
//! A slot whose address was taken (`ldloca`, `ldarga`) can be written through
//! the pointer at any later instruction, in any block, so a store to it says
//! nothing about what a later load reads. Value tracking treats such a slot as
//! unknown for the whole method.

use std::collections::BTreeSet;

use hao::dotnet::il::{Instruction, SlotAccess};

use crate::engine::blocks::Blocks;
use crate::engine::emul::Emulator;
use crate::engine::value::Value;

/// The address-taken slots of one method.
#[derive(Debug, Default)]
pub(crate) struct AddressTaken {
    locals: BTreeSet<u16>,
    arguments: BTreeSet<u16>,
}

impl AddressTaken {
    /// Collects the slots any instruction of `blocks` takes the address of.
    pub(crate) fn of(blocks: &Blocks) -> Self {
        let mut taken = Self::default();
        for block in blocks.blocks() {
            for instruction in &block.instructions {
                if let Some((SlotAccess::Address, local)) = instruction.local_access() {
                    taken.locals.insert(local);
                }
                if let Some((SlotAccess::Address, argument)) = instruction.arg_access() {
                    taken.arguments.insert(argument);
                }
            }
        }
        taken
    }

    /// Emulates `instruction` on `emulator`, leaving an address-taken slot it
    /// stores to unknown.
    pub(crate) fn emulate(&self, emulator: &mut Emulator, instruction: &Instruction) {
        emulator.emulate(instruction);
        if let Some((SlotAccess::Store, local)) = instruction.local_access() {
            if self.locals.contains(&local) {
                emulator.set_local(local as usize, Value::Unknown);
            }
        }
        if let Some((SlotAccess::Store, argument)) = instruction.arg_access() {
            if self.arguments.contains(&argument) {
                emulator.set_arg(argument as usize, Value::Unknown);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hao::dotnet::il::Emitter;
    use hao::dotnet::signature::TypeSig;

    #[test]
    fn a_store_to_an_address_taken_local_stays_unknown() {
        let body = Emitter::build(|e| {
            let taken = e.declare_local(TypeSig::INT32);
            let plain = e.declare_local(TypeSig::INT32);
            e.ldloca(taken).op(hao::dotnet::il::OpCode::Pop);
            e.ldc_i4(1).stloc(taken);
            e.ldc_i4(2).stloc(plain);
            e.ret();
        });
        let blocks = Blocks::from_body(&body).unwrap();
        let address_taken = AddressTaken::of(&blocks);

        let mut emulator = Emulator::new(0, 2);
        for instruction in &body.instructions {
            address_taken.emulate(&mut emulator, instruction);
        }
        assert_eq!(emulator.local(0), Value::Unknown);
        assert_eq!(emulator.local(1), Value::I32(2));
    }
}
