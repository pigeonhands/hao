//! [`MethodBody`] and its [`ExceptionHandler`]s, with in-place editing that
//! keeps branch targets intact.

use super::*;
use crate::dotnet::{entries::TypeDefOrRef, signature::TypeSig};
use crate::error::Result;

/// The index a new local gets in a body that has `declared` locals.
///
/// Panics when the body is full: a local signature holds at most `0xFFFE`
/// locals (ECMA-335 II.23.2.6).
pub(super) fn next_local_index(declared: usize) -> u16 {
    assert!(declared < 0xFFFE, "a method body has at most 65534 locals");
    declared as u16
}

/// What kind of exception handler an [`ExceptionHandler`] is.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
#[cfg_attr(feature = "reflect", repr(C))]
pub enum HandlerKind {
    /// `catch (T)`: runs when the exception is a `T`.
    Catch(TypeDefOrRef),
    /// `catch when (...)`: the filter code starts at the label and decides
    /// whether the handler runs.
    Filter(Label),
    /// `finally`: always runs when the protected block exits.
    Finally,
    /// `fault`: runs only when the protected block exits by an exception.
    Fault,
}

/// A protected region of a method body and its handler. Ranges are
/// half-open: `try_start..try_end` and `handler_start..handler_end`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct ExceptionHandler {
    /// The kind of handler, with its catch type or filter.
    pub kind: HandlerKind,
    /// First instruction of the `try` block.
    pub try_start: Label,
    /// The instruction after the `try` block.
    pub try_end: Label,
    /// First instruction of the handler.
    pub handler_start: Label,
    /// The instruction after the handler.
    pub handler_end: Label,
}

impl ExceptionHandler {
    /// `"catch"`, `"filter"`, `"finally"` or `"fault"`.
    pub fn kind_name(&self) -> &'static str {
        match self.kind {
            HandlerKind::Catch(_) => "catch",
            HandlerKind::Filter(_) => "filter",
            HandlerKind::Finally => "finally",
            HandlerKind::Fault => "fault",
        }
    }
}

/// The IL code of a method: its locals, instructions and exception handlers.
///
/// Build one with [`Emitter`], or edit a loaded one in place with
/// [`insert`](Self::insert), [`prefix`](Self::prefix), [`postfix`](Self::postfix)
/// and [`remove`](Self::remove), which keep branch targets pointing at the same
/// instructions. For many edits, [`edit`](Self::edit) batches them into one pass.
#[derive(Debug, Clone, PartialEq, Default)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct MethodBody {
    /// The deepest the evaluation stack gets. Writing computes it again and uses
    /// the larger value, so `0` is fine for new bodies.
    pub max_stack: u16,
    /// Whether locals start zeroed (`localsinit`). Verifiable code needs it if
    /// there are locals; [`Emitter::declare_local`] sets it.
    pub init_locals: bool,
    /// Local variable types, indexed by `ldloc`/`stloc`.
    pub locals: Vec<TypeSig>,
    /// The code. [`Label`]s index into this.
    pub instructions: Vec<Instruction>,
    /// `try` regions, innermost first.
    pub exception_handlers: Vec<ExceptionHandler>,
    /// Debug information (source lines, local names) for a Portable PDB. `None`
    /// by default; set it (or use [`Emitter`]'s sequence-point helpers) to make
    /// the written module debuggable. It never affects the emitted IL.
    pub debug: Option<MethodDebug>,
}

impl MethodBody {
    pub(super) fn remap_labels(&mut self, remap: impl Fn(usize) -> usize) {
        let f = |l: &mut Label| l.0 = remap(l.0);
        for instruction in &mut self.instructions {
            match &mut instruction.operand {
                Operand::Target(t) => f(t),
                Operand::Switch(targets) => targets.iter_mut().for_each(f),
                _ => {}
            }
        }
        for h in &mut self.exception_handlers {
            f(&mut h.try_start);
            f(&mut h.try_end);
            f(&mut h.handler_start);
            f(&mut h.handler_end);
            if let HandlerKind::Filter(start) = &mut h.kind {
                f(start);
            }
        }
        // Keep debug info pinned to the same instructions across edits.
        if let Some(debug) = &mut self.debug {
            for sp in &mut debug.sequence_points {
                sp.instruction = remap(sp.instruction);
            }
            for scope in &mut debug.scopes {
                scope.start = remap(scope.start);
                scope.end = remap(scope.end);
            }
        }
    }

    /// Inserts instructions before `index`. Branches and exception ranges that
    /// pointed at `index` or later keep pointing at the same instructions.
    pub fn insert(&mut self, index: usize, instructions: impl IntoIterator<Item = Instruction>) {
        let new: Vec<Instruction> = instructions.into_iter().collect();
        let count = new.len();
        self.remap_labels(|l| if l >= index { l + count } else { l });
        self.instructions.splice(index..index, new);
    }

    /// Inserts instructions before instruction `index`, like
    /// [`insert`](Self::insert): branches to `index` still reach the original
    /// instruction. For many edits use [`edit`](Self::edit).
    pub fn insert_before(
        &mut self,
        index: usize,
        instructions: impl IntoIterator<Item = Instruction>,
    ) {
        self.insert(index, instructions);
    }

    /// Inserts instructions right after instruction `index`; branches to the
    /// instruction after it still reach that instruction.
    pub fn insert_after(
        &mut self,
        index: usize,
        instructions: impl IntoIterator<Item = Instruction>,
    ) {
        assert!(
            index < self.instructions.len(),
            "insert_after index {index} is past the body's {} instructions",
            self.instructions.len()
        );
        self.insert(index + 1, instructions);
    }

    /// Runs `instructions` when the method starts, before its original code.
    pub fn prefix(&mut self, instructions: impl IntoIterator<Item = Instruction>) {
        self.insert(0, instructions);
    }

    /// Runs the instructions from `postfix` before every `ret`, with the return
    /// value (if any) on the stack; they must leave the value to return. Branches
    /// to a `ret` run the postfix too.
    pub fn postfix(&mut self, postfix: impl Fn() -> Vec<Instruction>) {
        self.edit(|editor| {
            let rets: Vec<usize> = (0..editor.instructions().len())
                .filter(|&i| editor.instructions()[i].opcode == OpCode::Ret)
                .collect();
            for ret in rets {
                let code = postfix();
                if code.is_empty() {
                    return;
                }
                // The `ret` becomes the postfix's first instruction, so branches to it run the postfix.
                editor.replace(ret, code.into_iter().chain([Instruction::ret()]));
            }
        });
    }

    /// Removes the instruction at `index`. Branches to it now target the next instruction.
    pub fn remove(&mut self, index: usize) -> Instruction {
        self.remap_labels(|l| if l > index { l - 1 } else { l });
        self.instructions.remove(index)
    }

    /// Replaces every operand equal to `from`, returning how many were replaced.
    pub fn replace_operand(&mut self, from: &Operand, to: Operand) -> usize {
        let mut count = 0;
        for instruction in &mut self.instructions {
            if instruction.operand == *from {
                instruction.operand = to.clone();
                count += 1;
            }
        }
        count
    }

    /// Index of the first instruction matching `f`.
    pub fn position(&self, f: impl Fn(&Instruction) -> bool) -> Option<usize> {
        self.instructions.iter().position(f)
    }

    /// The IL byte offset of each instruction as it is written to a module, in
    /// order: the offset of instruction `i` is `il_offsets()?[i]`, so the
    /// result has one entry per instruction. These are the offsets branch
    /// operands and debug info are encoded with. Writing widens a short form
    /// whose operand doesn't fit (a `br.s` over more than 127 bytes), and the
    /// offsets account for that.
    ///
    /// [`written_il_offsets`](Self::written_il_offsets) gives the same
    /// offsets together with the size of the written code, which is the
    /// offset of a label one past the last instruction.
    ///
    /// Fails when a branch targets a label past the end of the body.
    ///
    /// ```
    /// use hao::dotnet::il::{Instruction, MethodBody, OpCode, Operand};
    ///
    /// let body = MethodBody {
    ///     instructions: vec![
    ///         Instruction::new(OpCode::Ldc_I4, Operand::Int32(1000)),
    ///         Instruction::ret(),
    ///     ],
    ///     ..Default::default()
    /// };
    /// assert_eq!(body.il_offsets().unwrap(), [0, 5]);
    /// ```
    pub fn il_offsets(&self) -> Result<Vec<u32>> {
        Ok(self.written_il_offsets()?.instruction_offsets)
    }

    /// The index of the instruction that begins at IL byte `offset` of the
    /// written code (see [`il_offsets`](Self::il_offsets)), or `None` if no
    /// instruction starts exactly there (e.g. `offset` is mid-instruction or
    /// past the end). Useful for following a raw branch target or a PDB
    /// sequence point back to an instruction.
    ///
    /// This works out the whole body's offsets on each call; to look up many
    /// offsets, keep [`written_il_offsets`](Self::written_il_offsets) and use
    /// its [`instruction_at`](WrittenIlOffsets::instruction_at).
    pub fn instruction_at_offset(&self, offset: u32) -> Result<Option<usize>> {
        Ok(self.written_il_offsets()?.instruction_at(offset))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offsets_map_instructions_to_their_il_bytes() {
        // A 5-byte `ldc.i4 1000` (no short form) so there is a gap to test.
        let body = MethodBody {
            instructions: vec![
                Instruction::new(OpCode::Ldc_I4, Operand::Int32(1000)),
                Instruction::ret(),
            ],
            ..Default::default()
        };
        let offsets = body.il_offsets().unwrap();
        // One entry per instruction: the 5-byte load, then `ret`.
        assert_eq!(offsets, vec![0, 5]);
        // Each instruction is found at its own offset.
        for (index, &offset) in offsets.iter().enumerate() {
            assert_eq!(body.instruction_at_offset(offset).unwrap(), Some(index));
        }
        // Inside the load, and the end-of-code offset, resolve to nothing.
        assert_eq!(body.instruction_at_offset(2).unwrap(), None);
        assert_eq!(body.instruction_at_offset(6).unwrap(), None);
    }

    #[test]
    fn offsets_account_for_forms_widened_on_writing() {
        // `br.s` over 200 one-byte instructions is written as a 5-byte `br`.
        let mut instructions = vec![Instruction::branch(OpCode::Br_S, Label(201))];
        instructions.extend((0..200).map(|_| Instruction::simple(OpCode::Nop)));
        instructions.push(Instruction::ret());
        let mut body = MethodBody {
            instructions,
            ..Default::default()
        };
        let offsets = body.il_offsets().unwrap();
        assert_eq!(&offsets[..2], [0, 5]);
        assert_eq!(offsets[201], 205);
        assert_eq!(body.instruction_at_offset(5).unwrap(), Some(1));
        assert_eq!(body.instruction_at_offset(2).unwrap(), None);

        // A label past the end has no offset to encode.
        body.instructions[0].operand = Operand::Target(Label(999));
        assert!(body.il_offsets().is_err());
        assert!(body.instruction_at_offset(0).is_err());
    }

    #[test]
    fn postfix_runs_before_every_return() {
        let mut body = MethodBody {
            instructions: vec![
                Instruction::ldarg(0),
                Instruction::new(OpCode::Brtrue_S, Operand::Target(Label(3))),
                Instruction::ldc_i4(1),
                Instruction::ret(),
            ],
            ..Default::default()
        };
        body.postfix(|| vec![Instruction::ldc_i4(5), Instruction::simple(OpCode::Add)]);
        let opcodes: Vec<OpCode> = body.instructions.iter().map(|i| i.opcode).collect();
        assert_eq!(
            opcodes,
            [
                OpCode::Ldarg_0,
                OpCode::Brtrue_S,
                OpCode::Ldc_I4_1,
                OpCode::Ldc_I4_5,
                OpCode::Add,
                OpCode::Ret
            ]
        );
        // The branch to the old `ret` now runs the postfix.
        assert_eq!(body.instructions[1].operand, Operand::Target(Label(3)));
    }

    #[test]
    fn insert_and_remove_keep_branch_targets() {
        let mut body = MethodBody {
            instructions: vec![
                Instruction::simple(OpCode::Nop),
                Instruction::new(OpCode::Br_S, Operand::Target(Label(0))),
                Instruction::simple(OpCode::Ret),
            ],
            exception_handlers: vec![ExceptionHandler {
                kind: HandlerKind::Finally,
                try_start: Label(0),
                try_end: Label(2),
                handler_start: Label(2),
                handler_end: Label(3),
            }],
            ..Default::default()
        };
        body.insert(
            0,
            [
                Instruction::simple(OpCode::Ldnull),
                Instruction::simple(OpCode::Pop),
            ],
        );
        assert_eq!(body.instructions[3].operand, Operand::Target(Label(2)));
        assert_eq!(body.exception_handlers[0].handler_end, Label(5));

        body.remove(2);
        assert_eq!(body.instructions[2].operand, Operand::Target(Label(2)));
        assert_eq!(body.exception_handlers[0].try_start, Label(2));
    }
}
