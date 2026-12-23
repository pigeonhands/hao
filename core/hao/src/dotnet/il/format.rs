//! Formatting single instructions of a body as text, with a chosen way of
//! writing branch targets: [`MethodBody::format_instruction`],
//! [`MethodBody::format_operand`] and, for many instructions of one body,
//! [`MethodBody::instruction_formatter`].
//!
//! [`MethodBody::disassemble`] is the listing made of these lines.

use std::borrow::Cow;

use super::{
    disassemble::{write_instruction, write_operand},
    instruction_offsets,
    writer::fixed_body,
    Instruction, Label, MethodBody, OpCode,
};

/// How a branch target (the operand of a branch or `switch`) is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
#[cfg_attr(feature = "reflect", repr(C))]
pub enum BranchTargetStyle {
    /// `IL_0005`: the byte offset the target instruction is written at, in
    /// hex, as in [`MethodBody::disassemble`]. A label that names no
    /// instruction is written `IL_????`.
    #[default]
    IlOffset,
    /// `@3`: the index of the target instruction, as in [`Instruction`]'s
    /// [`Display`](std::fmt::Display) form.
    Index,
}

/// How [`MethodBody::format_instruction`] and its relatives write an
/// instruction. The default is the style of [`MethodBody::disassemble`].
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct InstructionFormat {
    /// How branch targets are written.
    pub branch_targets: BranchTargetStyle,
}

/// Formats the instructions of one [`MethodBody`], from
/// [`MethodBody::instruction_formatter`]. It works out the body's written
/// form and offsets once, so formatting every instruction through it costs
/// one pass over the body instead of one per instruction.
///
/// Instructions are formatted as they are written to a module: a short form
/// whose operand doesn't fit (a `br.s` over more than 127 bytes, an `ldloc.s`
/// of local 300) appears in its long form. When a branch targets a label past
/// the end of the body there is no written form, and the instructions are
/// formatted as they are stored.
#[derive(Debug, Clone)]
pub struct InstructionFormatter<'body> {
    instructions: Cow<'body, [Instruction]>,
    /// The offset of each instruction, then the code size.
    offsets: Vec<u32>,
    format: InstructionFormat,
}

impl InstructionFormatter<'_> {
    /// How many instructions the body has.
    pub fn instruction_count(&self) -> usize {
        self.instructions.len()
    }

    /// The opcode instruction `index` is written with, or `None` when the
    /// body has no such instruction.
    pub fn opcode(&self, index: usize) -> Option<OpCode> {
        Some(self.instructions.get(index)?.opcode)
    }

    /// Instruction `index` as text: its mnemonic, then its operand if it has
    /// one. `None` when the body has no such instruction.
    pub fn instruction(&self, index: usize) -> Option<String> {
        let mut text = String::new();
        write_instruction(&mut text, self.instructions.get(index)?, &|label| {
            self.label(label)
        })
        .expect("writing to a String cannot fail");
        Some(text)
    }

    /// The operand of instruction `index` as text, without the mnemonic;
    /// empty for an instruction that takes no operand. `None` when the body
    /// has no such instruction.
    pub fn operand(&self, index: usize) -> Option<String> {
        let mut text = String::new();
        write_operand(
            &mut text,
            &self.instructions.get(index)?.operand,
            &|label| self.label(label),
        )
        .expect("writing to a String cannot fail");
        Some(text)
    }

    /// `label` in the chosen [`BranchTargetStyle`]: what a branch to it is
    /// written as, and what names an instruction in a listing.
    pub fn label(&self, label: Label) -> String {
        match self.format.branch_targets {
            BranchTargetStyle::IlOffset => match self.offsets.get(label.0) {
                Some(offset) => format!("IL_{offset:04x}"),
                None => "IL_????".to_owned(),
            },
            BranchTargetStyle::Index => format!("@{}", label.0),
        }
    }
}

impl MethodBody {
    /// A formatter for this body's instructions in the given `format`. Use it
    /// to format many instructions of the body;
    /// [`format_instruction`](Self::format_instruction) formats one.
    ///
    /// ```
    /// use hao::dotnet::il::{BranchTargetStyle, Emitter, InstructionFormat, OpCode};
    ///
    /// let body = Emitter::build(|e| {
    ///     let done = e.label();
    ///     e.ldarg(0).branch(OpCode::Brfalse_S, done);
    ///     e.ldstr("yes").pop();
    ///     e.mark(done);
    ///     e.ret();
    /// });
    /// let by_index = InstructionFormat { branch_targets: BranchTargetStyle::Index };
    /// let formatter = body.instruction_formatter(&by_index);
    /// let lines: Vec<String> = (0..formatter.instruction_count())
    ///     .map(|index| format!("{}: {}", index, formatter.instruction(index).unwrap()))
    ///     .collect();
    /// assert_eq!(
    ///     lines,
    ///     ["0: ldarg.0", "1: brfalse.s @4", "2: ldstr \"yes\"", "3: pop", "4: ret"]
    /// );
    /// ```
    pub fn instruction_formatter(&self, format: &InstructionFormat) -> InstructionFormatter<'_> {
        // An out-of-range label makes the written form unavailable; the code
        // is then formatted as it stands.
        let (instructions, offsets) = match fixed_body(self) {
            Ok(fixed) => fixed,
            Err(_) => (
                Cow::Borrowed(self.instructions.as_slice()),
                instruction_offsets(&self.instructions),
            ),
        };
        InstructionFormatter {
            instructions,
            offsets,
            format: format.clone(),
        }
    }

    /// Instruction `index` as text (its mnemonic, then its operand if it has
    /// one), with branch targets written the way `format` says. `None` when
    /// the body has no such instruction.
    ///
    /// The text is that of the instruction's line in
    /// [`disassemble`](Self::disassemble), after the `IL_xxxx: ` label. This
    /// works out the whole body's offsets on each call; to format many
    /// instructions use [`instruction_formatter`](Self::instruction_formatter).
    ///
    /// ```
    /// use hao::dotnet::il::{BranchTargetStyle, Emitter, InstructionFormat, OpCode};
    ///
    /// let body = Emitter::build(|e| {
    ///     let done = e.label();
    ///     e.ldarg(0).branch(OpCode::Brfalse_S, done);
    ///     e.ldc_i4(1000).pop();
    ///     e.mark(done);
    ///     e.ret();
    /// });
    /// let by_offset = InstructionFormat::default();
    /// let by_index = InstructionFormat { branch_targets: BranchTargetStyle::Index };
    /// assert_eq!(body.format_instruction(1, &by_offset).unwrap(), "brfalse.s IL_0009");
    /// assert_eq!(body.format_instruction(1, &by_index).unwrap(), "brfalse.s @4");
    /// assert_eq!(body.format_operand(1, &by_index).unwrap(), "@4");
    /// assert_eq!(body.format_operand(2, &by_index).unwrap(), "1000");
    /// assert_eq!(body.format_operand(4, &by_index).unwrap(), "");
    /// assert_eq!(body.format_instruction(5, &by_index), None);
    /// ```
    pub fn format_instruction(&self, index: usize, format: &InstructionFormat) -> Option<String> {
        self.instruction_formatter(format).instruction(index)
    }

    /// The operand of instruction `index` as text, without the mnemonic, with
    /// branch targets written the way `format` says; empty for an instruction
    /// that takes no operand. `None` when the body has no such instruction.
    ///
    /// See [`format_instruction`](Self::format_instruction).
    pub fn format_operand(&self, index: usize, format: &InstructionFormat) -> Option<String> {
        self.instruction_formatter(format).operand(index)
    }
}
