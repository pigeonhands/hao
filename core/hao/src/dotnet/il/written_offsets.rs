//! The byte offsets a body's instructions have once written:
//! [`MethodBody::written_il_offsets`].

use super::{body_il_offsets, Label, MethodBody};
use crate::error::Result;

/// Where each instruction of a [`MethodBody`] lands in the written code, from
/// [`MethodBody::written_il_offsets`].
///
/// Writing widens a short form whose operand doesn't fit (a `br.s` over more
/// than 127 bytes, an `ldloc.s` of local 300), so these can differ from
/// [`instruction_offsets`](super::instruction_offsets), which sizes the
/// instructions in the form they are stored in.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct WrittenIlOffsets {
    /// The offset of each instruction, by instruction index: one entry per
    /// instruction, ascending.
    pub instruction_offsets: Vec<u32>,
    /// The size of the written code in bytes: the offset just past the last
    /// instruction, which is what a label one past the last instruction (the
    /// end of a `try` block or handler that closes the body) is written as.
    pub code_size: u32,
}

impl WrittenIlOffsets {
    /// The offset `label` is written as: its instruction's offset, or
    /// [`code_size`](Self::code_size) for the label one past the last
    /// instruction. `None` for a label further out.
    pub fn offset_of(&self, label: Label) -> Option<u32> {
        match self.instruction_offsets.get(label.0) {
            Some(offset) => Some(*offset),
            None if label.0 == self.instruction_offsets.len() => Some(self.code_size),
            None => None,
        }
    }

    /// The index of the instruction that starts at `offset`, or `None` when
    /// none starts exactly there: `offset` is inside an instruction, or at or
    /// past [`code_size`](Self::code_size).
    pub fn instruction_at(&self, offset: u32) -> Option<usize> {
        self.instruction_offsets.binary_search(&offset).ok()
    }

    /// The label `offset` names: the instruction that starts there, or the
    /// label one past the last instruction for
    /// [`code_size`](Self::code_size). The inverse of
    /// [`offset_of`](Self::offset_of).
    pub fn label_at(&self, offset: u32) -> Option<Label> {
        if offset == self.code_size {
            return Some(Label(self.instruction_offsets.len()));
        }
        self.instruction_at(offset).map(Label)
    }
}

impl MethodBody {
    /// The IL byte offset of each instruction as it is written to a module,
    /// together with the size of the written code. These are the offsets
    /// branch operands, exception handler ranges and debug info are encoded
    /// with.
    ///
    /// [`il_offsets`](Self::il_offsets) is the same list of instruction
    /// offsets without the code size.
    ///
    /// Fails when a branch targets a label past the end of the body.
    ///
    /// ```
    /// use hao::dotnet::il::{Instruction, Label, MethodBody, OpCode, Operand};
    ///
    /// let body = MethodBody {
    ///     instructions: vec![
    ///         Instruction::new(OpCode::Ldc_I4, Operand::Int32(1000)),
    ///         Instruction::ret(),
    ///     ],
    ///     ..Default::default()
    /// };
    /// let written = body.written_il_offsets().unwrap();
    /// assert_eq!(written.instruction_offsets, [0, 5]);
    /// assert_eq!(written.code_size, 6);
    /// assert_eq!(written.offset_of(Label(2)), Some(6));
    /// assert_eq!(written.instruction_at(5), Some(1));
    /// ```
    pub fn written_il_offsets(&self) -> Result<WrittenIlOffsets> {
        let mut instruction_offsets = body_il_offsets(self)?;
        let code_size = instruction_offsets
            .pop()
            .expect("the offsets end with the code size");
        Ok(WrittenIlOffsets {
            instruction_offsets,
            code_size,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dotnet::il::{instruction_offsets, Instruction, OpCode, Operand};

    /// `br.s` over 200 one-byte `nop`s to the closing `ret`.
    fn far_short_branch() -> MethodBody {
        let mut instructions = vec![Instruction::branch(OpCode::Br_S, Label(201))];
        instructions.extend((0..200).map(|_| Instruction::simple(OpCode::Nop)));
        instructions.push(Instruction::ret());
        MethodBody {
            instructions,
            ..Default::default()
        }
    }

    #[test]
    fn written_offsets_end_with_the_code_size() {
        let body = MethodBody {
            instructions: vec![
                Instruction::new(OpCode::Ldc_I4, Operand::Int32(1000)),
                Instruction::ret(),
            ],
            ..Default::default()
        };
        let written = body.written_il_offsets().unwrap();
        assert_eq!(written.instruction_offsets, [0, 5]);
        assert_eq!(written.code_size, 6);
        assert_eq!(written.offset_of(Label(0)), Some(0));
        assert_eq!(written.offset_of(Label(2)), Some(6));
        assert_eq!(written.offset_of(Label(3)), None);
        assert_eq!(written.instruction_at(5), Some(1));
        assert_eq!(written.instruction_at(2), None);
        assert_eq!(written.instruction_at(6), None);
        assert_eq!(written.label_at(6), Some(Label(2)));
        assert_eq!(written.label_at(5), Some(Label(1)));
        assert_eq!(written.label_at(7), None);

        let empty = MethodBody::default().written_il_offsets().unwrap();
        assert_eq!(empty, WrittenIlOffsets::default());
        assert_eq!(empty.label_at(0), Some(Label(0)));
    }

    #[test]
    fn every_offset_query_of_a_body_agrees() {
        let body = far_short_branch();
        let written = body.written_il_offsets().unwrap();
        assert_eq!(written.instruction_offsets, body.il_offsets().unwrap());
        for (index, &offset) in written.instruction_offsets.iter().enumerate() {
            assert_eq!(body.instruction_at_offset(offset).unwrap(), Some(index));
            assert_eq!(written.instruction_at(offset), Some(index));
        }
        // The end of the code starts no instruction, for either query.
        assert_eq!(body.instruction_at_offset(written.code_size).unwrap(), None);
        assert_eq!(written.instruction_at(written.code_size), None);
    }

    #[test]
    fn stored_form_offsets_differ_only_where_writing_widens() {
        // Stored, the branch is 2 bytes; written, it is a 5-byte `br`.
        let body = far_short_branch();
        let stored = instruction_offsets(&body.instructions);
        let written = body.written_il_offsets().unwrap();
        assert_eq!(stored.len(), body.instructions.len() + 1);
        assert_eq!(&stored[..2], [0, 2]);
        assert_eq!(&written.instruction_offsets[..2], [0, 5]);
        assert_eq!(*stored.last().unwrap(), 203);
        assert_eq!(written.code_size, 206);

        // With nothing to widen the two agree, code size included.
        let body = MethodBody {
            instructions: vec![Instruction::ldc_i4(1), Instruction::ret()],
            ..Default::default()
        };
        let stored = instruction_offsets(&body.instructions);
        let written = body.written_il_offsets().unwrap();
        assert_eq!(stored[..2], written.instruction_offsets[..]);
        assert_eq!(stored[2], written.code_size);
    }

    #[test]
    fn a_label_past_the_end_has_no_written_offsets() {
        let mut body = far_short_branch();
        body.instructions[0].operand = Operand::Target(Label(999));
        assert!(body.written_il_offsets().is_err());
    }
}
