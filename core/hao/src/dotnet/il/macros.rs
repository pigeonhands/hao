//! Macro and short opcode forms (ECMA-335 III.1.4, III.3): `ldarg.0`,
//! `ldc.i4.s`, `br.s` and friends are compact encodings of a general
//! instruction (`ldarg 0`, `ldc.i4`, `br`).
//!
//! [`MethodBody::simplify_macros`] expands every compact form to its general
//! one, so an analysis sees one opcode per operation;
//! [`MethodBody::optimize_macros`] picks the smallest encoding of each again.
//! Neither changes the instruction count, so labels stay valid:
//!
//! ```
//! use hao::dotnet::il::{Emitter, OpCode, Operand};
//!
//! let mut body = Emitter::build(|e| {
//!     e.ldarg(0).ldc_i4(1).op(OpCode::Add).ret();
//! });
//! body.simplify_macros();
//! assert_eq!(body.instructions[0].opcode, OpCode::Ldarg);
//! assert_eq!(body.instructions[0].operand, Operand::Arg(0));
//! assert_eq!(body.instructions[1].opcode, OpCode::Ldc_I4);
//!
//! body.optimize_macros();
//! assert_eq!(body.instructions[0].opcode, OpCode::Ldarg_0);
//! assert_eq!(body.instructions[1].opcode, OpCode::Ldc_I4_1);
//! ```

use super::{instruction_offsets, Instruction, MethodBody, OpCode, Operand, OperandType};

impl OpCode {
    /// The general form of a macro or short-operand opcode: `ldarg.0` and
    /// `ldarg.s` → `ldarg`, `ldc.i4.m1`/`ldc.i4.s` → `ldc.i4`, `br.s` → `br`,
    /// `leave.s` → `leave`. Every other opcode is its own long form.
    ///
    /// Only the opcode changes; an instruction also needs its implied operand
    /// spelled out, which [`Instruction::simplify_macro`] does.
    ///
    /// ```
    /// use hao::dotnet::il::OpCode;
    ///
    /// assert_eq!(OpCode::Ldloc_2.long_form(), OpCode::Ldloc);
    /// assert_eq!(OpCode::Blt_Un_S.long_form(), OpCode::Blt_Un);
    /// assert_eq!(OpCode::Add.long_form(), OpCode::Add);
    /// ```
    pub fn long_form(self) -> OpCode {
        use OpCode::*;
        match self {
            Ldarg_0 | Ldarg_1 | Ldarg_2 | Ldarg_3 | Ldarg_S => Ldarg,
            Ldloc_0 | Ldloc_1 | Ldloc_2 | Ldloc_3 | Ldloc_S => Ldloc,
            Stloc_0 | Stloc_1 | Stloc_2 | Stloc_3 | Stloc_S => Stloc,
            Ldarga_S => Ldarga,
            Starg_S => Starg,
            Ldloca_S => Ldloca,
            Ldc_I4_M1 | Ldc_I4_0 | Ldc_I4_1 | Ldc_I4_2 | Ldc_I4_3 | Ldc_I4_4 | Ldc_I4_5
            | Ldc_I4_6 | Ldc_I4_7 | Ldc_I4_8 | Ldc_I4_S => Ldc_I4,
            Br_S => Br,
            Brfalse_S => Brfalse,
            Brtrue_S => Brtrue,
            Beq_S => Beq,
            Bge_S => Bge,
            Bgt_S => Bgt,
            Ble_S => Ble,
            Blt_S => Blt,
            Bne_Un_S => Bne_Un,
            Bge_Un_S => Bge_Un,
            Bgt_Un_S => Bgt_Un,
            Ble_Un_S => Ble_Un,
            Blt_Un_S => Blt_Un,
            Leave_S => Leave,
            other => other,
        }
    }

    /// The form of this opcode with a one-byte operand: `ldarg` → `ldarg.s`,
    /// `ldc.i4` → `ldc.i4.s`, `br` → `br.s`. A one-byte form is its own short
    /// form; `None` for opcodes that have none (including the operand-less
    /// macros such as `ldarg.0`, which [`MethodBody::optimize_macros`] picks
    /// from the operand's value).
    ///
    /// ```
    /// use hao::dotnet::il::OpCode;
    ///
    /// assert_eq!(OpCode::Ldloca.short_form(), Some(OpCode::Ldloca_S));
    /// assert_eq!(OpCode::Leave.short_form(), Some(OpCode::Leave_S));
    /// assert_eq!(OpCode::Br_S.short_form(), Some(OpCode::Br_S));
    /// assert_eq!(OpCode::Switch.short_form(), None);
    /// ```
    pub fn short_form(self) -> Option<OpCode> {
        use OpCode::*;
        Some(match self {
            Ldarg | Ldarg_S => Ldarg_S,
            Ldarga | Ldarga_S => Ldarga_S,
            Starg | Starg_S => Starg_S,
            Ldloc | Ldloc_S => Ldloc_S,
            Ldloca | Ldloca_S => Ldloca_S,
            Stloc | Stloc_S => Stloc_S,
            Ldc_I4 | Ldc_I4_S => Ldc_I4_S,
            Br | Br_S => Br_S,
            Brfalse | Brfalse_S => Brfalse_S,
            Brtrue | Brtrue_S => Brtrue_S,
            Beq | Beq_S => Beq_S,
            Bge | Bge_S => Bge_S,
            Bgt | Bgt_S => Bgt_S,
            Ble | Ble_S => Ble_S,
            Blt | Blt_S => Blt_S,
            Bne_Un | Bne_Un_S => Bne_Un_S,
            Bge_Un | Bge_Un_S => Bge_Un_S,
            Bgt_Un | Bgt_Un_S => Bgt_Un_S,
            Ble_Un | Ble_Un_S => Ble_Un_S,
            Blt_Un | Blt_Un_S => Blt_Un_S,
            Leave | Leave_S => Leave_S,
            _ => return None,
        })
    }
}

/// The `ldarg.N`/`ldloc.N`/`stloc.N` macro for slot `index` of the general
/// opcode `long`, if there is one.
fn slot_macro(long: OpCode, index: u16) -> Option<OpCode> {
    use OpCode::*;
    let macros = match long {
        Ldarg => [Ldarg_0, Ldarg_1, Ldarg_2, Ldarg_3],
        Ldloc => [Ldloc_0, Ldloc_1, Ldloc_2, Ldloc_3],
        Stloc => [Stloc_0, Stloc_1, Stloc_2, Stloc_3],
        _ => return None,
    };
    macros.get(usize::from(index)).copied()
}

/// The `ldc.i4.N` macro for `value`, if there is one.
fn constant_macro(value: i32) -> Option<OpCode> {
    use OpCode::*;
    const MACROS: [OpCode; 10] = [
        Ldc_I4_M1, Ldc_I4_0, Ldc_I4_1, Ldc_I4_2, Ldc_I4_3, Ldc_I4_4, Ldc_I4_5, Ldc_I4_6, Ldc_I4_7,
        Ldc_I4_8,
    ];
    MACROS
        .get(usize::try_from(value.checked_add(1)?).ok()?)
        .copied()
}

impl Instruction {
    /// Rewrites this instruction in its general form with an explicit operand:
    /// `ldarg.1` → `ldarg 1`, `stloc.s 5` → `stloc 5`, `ldc.i4.m1` →
    /// `ldc.i4 -1`, `beq.s` → `beq`. Other instructions are left alone.
    ///
    /// ```
    /// use hao::dotnet::il::{Instruction, OpCode, Operand};
    ///
    /// let mut load = Instruction::simple(OpCode::Ldc_I4_M1);
    /// load.simplify_macro();
    /// assert_eq!(load, Instruction::new(OpCode::Ldc_I4, Operand::Int32(-1)));
    /// ```
    pub fn simplify_macro(&mut self) {
        use OpCode::*;
        let implied = match self.opcode {
            Ldarg_0 => Some(Operand::Arg(0)),
            Ldarg_1 => Some(Operand::Arg(1)),
            Ldarg_2 => Some(Operand::Arg(2)),
            Ldarg_3 => Some(Operand::Arg(3)),
            Ldloc_0 | Stloc_0 => Some(Operand::Local(0)),
            Ldloc_1 | Stloc_1 => Some(Operand::Local(1)),
            Ldloc_2 | Stloc_2 => Some(Operand::Local(2)),
            Ldloc_3 | Stloc_3 => Some(Operand::Local(3)),
            Ldc_I4_M1 => Some(Operand::Int32(-1)),
            Ldc_I4_0 => Some(Operand::Int32(0)),
            Ldc_I4_1 => Some(Operand::Int32(1)),
            Ldc_I4_2 => Some(Operand::Int32(2)),
            Ldc_I4_3 => Some(Operand::Int32(3)),
            Ldc_I4_4 => Some(Operand::Int32(4)),
            Ldc_I4_5 => Some(Operand::Int32(5)),
            Ldc_I4_6 => Some(Operand::Int32(6)),
            Ldc_I4_7 => Some(Operand::Int32(7)),
            Ldc_I4_8 => Some(Operand::Int32(8)),
            _ => None,
        };
        if let Some(operand) = implied {
            self.operand = operand;
        }
        self.opcode = self.opcode.long_form();
    }

    /// Rewrites an argument, local or `ldc.i4` instruction in its smallest
    /// encoding for its operand: `ldarg 0` → `ldarg.0`, `ldloc 9` → `ldloc.s 9`,
    /// `ldc.i4 100` → `ldc.i4.s 100`, and a short form whose operand no longer
    /// fits back to the long form. Branches are left alone, since their size
    /// depends on the layout of the whole body; see
    /// [`MethodBody::optimize_branches`].
    ///
    /// ```
    /// use hao::dotnet::il::{Instruction, OpCode, Operand};
    ///
    /// let mut store = Instruction::new(OpCode::Stloc, Operand::Local(2));
    /// store.optimize_macro();
    /// assert_eq!(store.opcode, OpCode::Stloc_2);
    /// assert_eq!(store.operand, Operand::None);
    /// ```
    pub fn optimize_macro(&mut self) {
        let long = self.opcode.long_form();
        let shortest = match (long, &self.operand) {
            (OpCode::Ldarg | OpCode::Ldarga | OpCode::Starg, &Operand::Arg(index))
            | (OpCode::Ldloc | OpCode::Ldloca | OpCode::Stloc, &Operand::Local(index)) => {
                match slot_macro(long, index) {
                    Some(slot_macro) => Some((slot_macro, Operand::None)),
                    None if index <= u16::from(u8::MAX) => {
                        long.short_form().map(|s| (s, self.operand.clone()))
                    }
                    None => Some((long, self.operand.clone())),
                }
            }
            (OpCode::Ldc_I4, &Operand::Int32(value)) => Some(match constant_macro(value) {
                Some(constant_macro) => (constant_macro, Operand::None),
                None if i8::try_from(value).is_ok() => (OpCode::Ldc_I4_S, Operand::Int32(value)),
                None => (OpCode::Ldc_I4, Operand::Int32(value)),
            }),
            _ => None,
        };
        if let Some((opcode, operand)) = shortest {
            self.opcode = opcode;
            self.operand = operand;
        }
    }
}

impl MethodBody {
    /// Expands every macro and short form to its general form with an explicit
    /// operand ([`Instruction::simplify_macro`]), including short branches.
    /// The instruction count is unchanged, so labels stay valid.
    ///
    /// ```
    /// use hao::dotnet::il::{Instruction, Label, MethodBody, OpCode};
    ///
    /// let mut body = MethodBody {
    ///     instructions: vec![Instruction::branch(OpCode::Br_S, Label(1)), Instruction::ret()],
    ///     ..Default::default()
    /// };
    /// body.simplify_macros();
    /// assert_eq!(body.instructions[0].opcode, OpCode::Br);
    /// ```
    pub fn simplify_macros(&mut self) {
        self.instructions
            .iter_mut()
            .for_each(Instruction::simplify_macro);
    }

    /// Rewrites every instruction in its smallest encoding: argument, local and
    /// `ldc.i4` forms ([`Instruction::optimize_macro`]) and then branches
    /// ([`optimize_branches`](Self::optimize_branches)).
    pub fn optimize_macros(&mut self) {
        self.instructions
            .iter_mut()
            .for_each(Instruction::optimize_macro);
        self.optimize_branches();
    }

    /// Uses the short (one-byte offset) form of every branch whose target is
    /// close enough, and the long form of every other.
    ///
    /// Shortening one branch moves the code after it, which can bring other
    /// targets into range; so every branch starts short and those that don't
    /// fit are widened, repeating until none changes. A branch to a label past
    /// the end of the body stays (or becomes) long.
    ///
    /// ```
    /// use hao::dotnet::il::{Instruction, Label, MethodBody, OpCode};
    ///
    /// let mut body = MethodBody {
    ///     instructions: vec![Instruction::br(Label(1)), Instruction::ret()],
    ///     ..Default::default()
    /// };
    /// body.optimize_branches();
    /// assert_eq!(body.instructions[0].opcode, OpCode::Br_S);
    /// ```
    pub fn optimize_branches(&mut self) {
        let len = self.instructions.len();
        for instruction in &mut self.instructions {
            let Operand::Target(target) = instruction.operand else {
                continue;
            };
            let form = if target.0 <= len {
                instruction.opcode.short_form()
            } else {
                Some(instruction.opcode.long_form())
            };
            if let Some(form) = form {
                instruction.opcode = form;
            }
        }
        let widened = widen_short_branches(&mut self.instructions);
        debug_assert!(widened.is_ok(), "only in-range branches are short");
    }
}

/// Widens every short branch whose target is out of one-byte range, repeating
/// until all fit (widening moves later code, which can push other targets out
/// of range). Returns whether any branch changed, or the first target label
/// past the end of the body.
pub(crate) fn widen_short_branches(instructions: &mut [Instruction]) -> Result<bool, usize> {
    let mut any_changed = false;
    loop {
        let offsets = instruction_offsets(instructions);
        let mut changed = false;
        for (index, instruction) in instructions.iter_mut().enumerate() {
            let Operand::Target(target) = instruction.operand else {
                continue;
            };
            if instruction.opcode.operand_type() != OperandType::ShortBranch {
                continue;
            }
            let target = *offsets.get(target.0).ok_or(target.0)? as i64;
            if i8::try_from(target - offsets[index + 1] as i64).is_err() {
                instruction.opcode = instruction.opcode.long_form();
                changed = true;
            }
        }
        if !changed {
            return Ok(any_changed);
        }
        any_changed = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dotnet::il::Label;
    use strum::IntoEnumIterator;

    /// One instruction per macro and short form, with operands at the edges of
    /// each form's range.
    fn every_form() -> Vec<Instruction> {
        use OpCode::*;
        let mut code = vec![];
        for index in [0u16, 1, 2, 3, 4, 255, 256, 65535] {
            for opcode in [Ldarg, Ldarga, Starg] {
                code.push(Instruction::new(opcode, Operand::Arg(index)));
            }
            for opcode in [Ldloc, Ldloca, Stloc] {
                code.push(Instruction::new(opcode, Operand::Local(index)));
            }
        }
        for value in [
            i32::MIN,
            -129,
            -128,
            -2,
            -1,
            0,
            1,
            7,
            8,
            9,
            127,
            128,
            i32::MAX,
        ] {
            code.push(Instruction::new(Ldc_I4, Operand::Int32(value)));
        }
        code
    }

    #[test]
    fn long_and_short_forms_round_trip() {
        for opcode in OpCode::iter() {
            let long = opcode.long_form();
            assert_eq!(long.long_form(), long, "{opcode}");
            if let Some(short) = opcode.short_form() {
                assert_eq!(short.long_form(), long, "{opcode}");
                assert_eq!(short.short_form(), Some(short), "{opcode}");
                assert!(
                    matches!(
                        short.operand_type(),
                        OperandType::ShortI | OperandType::ShortVar | OperandType::ShortBranch
                    ),
                    "{opcode}"
                );
            }
            if long != opcode {
                assert_ne!(
                    long.operand_type(),
                    opcode.operand_type(),
                    "{opcode} has a different encoding from {long}"
                );
            }
        }
    }

    /// Every encoding of `general` (a general-form instruction): each opcode
    /// whose long form it is, with the operand implied or explicit, that
    /// simplifies back to `general` and whose operand fits its encoding.
    fn encodings_of(general: &Instruction) -> Vec<Instruction> {
        OpCode::iter()
            .filter(|opcode| opcode.long_form() == general.opcode)
            .map(|opcode| match opcode.operand_type() {
                OperandType::None => Instruction::simple(opcode),
                _ => Instruction::new(opcode, general.operand.clone()),
            })
            .filter(|candidate| {
                let mut simplified = candidate.clone();
                simplified.simplify_macro();
                let fits = match (candidate.opcode.operand_type(), &candidate.operand) {
                    (OperandType::ShortVar, Operand::Arg(i) | Operand::Local(i)) => *i <= 255,
                    (OperandType::ShortI, Operand::Int32(v)) => i8::try_from(*v).is_ok(),
                    _ => true,
                };
                fits && simplified == *general
            })
            .collect()
    }

    #[test]
    fn optimize_picks_the_smallest_form_and_simplify_undoes_it() {
        let general = every_form();
        let mut body = MethodBody {
            instructions: general.clone(),
            ..Default::default()
        };
        body.optimize_macros();
        for (optimized, original) in body.instructions.iter().zip(&general) {
            let encodings = encodings_of(original);
            assert!(
                encodings.contains(optimized),
                "{original:?} → {optimized:?}"
            );
            let smallest = encodings.iter().map(Instruction::size).min().unwrap();
            assert_eq!(optimized.size(), smallest, "{original:?} → {optimized:?}");
        }
        body.simplify_macros();
        assert_eq!(body.instructions, general);
    }

    #[test]
    fn oversized_short_operands_are_widened() {
        let mut too_big = Instruction::new(OpCode::Ldloc_S, Operand::Local(300));
        too_big.optimize_macro();
        assert_eq!(too_big.opcode, OpCode::Ldloc);
        let mut too_big = Instruction::new(OpCode::Ldc_I4_S, Operand::Int32(1000));
        too_big.optimize_macro();
        assert_eq!(too_big.opcode, OpCode::Ldc_I4);
    }

    #[test]
    fn every_short_branch_simplifies_to_its_long_form() {
        for opcode in OpCode::iter().filter(|op| op.operand_type() == OperandType::ShortBranch) {
            let mut branch = Instruction::branch(opcode, Label(0));
            branch.simplify_macro();
            assert_eq!(branch.opcode.operand_type(), OperandType::Branch);
            assert_eq!(branch.opcode.short_form(), Some(opcode));
        }
    }

    /// `n` one-byte instructions.
    fn nops(n: usize) -> impl Iterator<Item = Instruction> {
        std::iter::repeat_with(|| Instruction::simple(OpCode::Nop)).take(n)
    }

    #[test]
    fn branches_shrink_only_when_they_fit() {
        // 0: br 2   1: (127 nops) ... a 2-byte br.s ends at offset 2, so a target
        // 127 bytes further is the furthest that fits.
        let mut code = vec![Instruction::br(Label(128))];
        code.extend(nops(127));
        code.push(Instruction::br(Label(258)));
        code.extend(nops(129));
        code.push(Instruction::ret());
        let mut body = MethodBody {
            instructions: code,
            ..Default::default()
        };
        body.optimize_branches();
        assert_eq!(body.instructions[0].opcode, OpCode::Br_S);
        assert_eq!(body.instructions[128].opcode, OpCode::Br);
    }

    #[test]
    fn shrinking_one_branch_can_bring_another_into_range() {
        // The first branch jumps over the second; it fits only once the second is short.
        let mut code = vec![Instruction::br(Label(126))];
        code.extend(nops(123));
        code.push(Instruction::br(Label(125)));
        code.push(Instruction::simple(OpCode::Nop));
        code.push(Instruction::ret());
        let mut body = MethodBody {
            instructions: code,
            ..Default::default()
        };
        body.optimize_branches();
        assert_eq!(body.instructions[0].opcode, OpCode::Br_S);
        assert_eq!(body.instructions[124].opcode, OpCode::Br_S);
    }

    #[test]
    fn a_branch_past_the_end_stays_long() {
        let mut body = MethodBody {
            instructions: vec![Instruction::branch(OpCode::Brtrue_S, Label(9))],
            ..Default::default()
        };
        body.optimize_branches();
        assert_eq!(body.instructions[0].opcode, OpCode::Brtrue);
    }
}
