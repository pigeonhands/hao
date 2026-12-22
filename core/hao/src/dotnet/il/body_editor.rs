//! [`BodyEditor`]: many inserts, replacements and removals on a
//! [`MethodBody`], applied in one pass.
//!
//! [`MethodBody::insert`] and [`MethodBody::remove`] each shift the whole
//! instruction list and rewrite every label, so a loop of them over a body is
//! quadratic. [`MethodBody::edit`] collects the edits against the original
//! instruction indices instead and rebuilds the body once.

use std::collections::BTreeMap;

use super::*;
use crate::dotnet::signature::TypeSig;

/// The edits recorded at one original instruction index.
#[derive(Default)]
struct SlotEdit {
    /// Code placed before the instruction, which labels to it skip.
    before: Vec<Instruction>,
    /// Code placed at the instruction's position, which labels to it reach.
    at: Vec<Instruction>,
    /// What the instruction becomes: `None` keeps it, an empty list removes it.
    replacement: Option<Vec<Instruction>>,
    /// Code placed after the instruction (and its replacement).
    after: Vec<Instruction>,
}

/// Edits to a [`MethodBody`], made through [`MethodBody::edit`].
///
/// Every index names an instruction of the body as it was when editing
/// started, however many edits come before it; nothing changes until the
/// closure returns. Branch targets, exception ranges and debug info are then
/// remapped once:
///
/// - a label to instruction `i` points at what `i` became: the original
///   instruction, or the first instruction of its [`replace`](Self::replace)ment,
///   never at code from [`insert_before`](Self::insert_before); code from
///   [`insert_at`](Self::insert_at) takes the label over, so it points at the
///   first instruction inserted there;
/// - a label to a [removed](Self::remove) instruction points at the next
///   instruction in the edited body;
/// - branch targets inside inserted or replacement code also name original
///   indices and are remapped the same way (so `Label(i)` in code inserted
///   before `i` jumps over the rest of that code to instruction `i`).
///
/// Several inserts at one index keep the order they were made in.
///
/// ```
/// use hao::dotnet::il::{Instruction, Label, MethodBody, OpCode, Operand};
///
/// let mut body = MethodBody {
///     instructions: vec![
///         Instruction::new(OpCode::Br, Operand::Target(Label(2))),
///         Instruction::simple(OpCode::Nop),
///         Instruction::ret(),
///     ],
///     ..Default::default()
/// };
/// body.edit(|editor| {
///     editor.remove(1);
///     editor.insert_before(2, [Instruction::simple(OpCode::Ldnull), Instruction::simple(OpCode::Pop)]);
///     editor.insert_after(0, [Instruction::simple(OpCode::Nop)]);
/// });
/// let opcodes: Vec<OpCode> = body.instructions.iter().map(|i| i.opcode).collect();
/// assert_eq!(opcodes, [OpCode::Br, OpCode::Nop, OpCode::Ldnull, OpCode::Pop, OpCode::Ret]);
/// // The branch still targets the `ret`, past the code inserted before it.
/// assert_eq!(body.instructions[0].operand, Operand::Target(Label(4)));
/// ```
pub struct BodyEditor<'a> {
    body: &'a MethodBody,
    slots: BTreeMap<usize, SlotEdit>,
    new_locals: Vec<TypeSig>,
}

impl<'a> BodyEditor<'a> {
    fn new(body: &'a MethodBody) -> Self {
        Self {
            body,
            slots: BTreeMap::new(),
            new_locals: Vec::new(),
        }
    }

    /// The body as it was before editing; indices passed to the editor index
    /// its [`instructions`](MethodBody::instructions).
    pub fn body(&self) -> &MethodBody {
        self.body
    }

    /// The original instructions.
    pub fn instructions(&self) -> &[Instruction] {
        &self.body.instructions
    }

    fn slot(&mut self, index: usize, max_index: usize) -> &mut SlotEdit {
        assert!(
            index <= max_index,
            "edit index {index} is past the body's {} instructions",
            self.body.instructions.len()
        );
        self.slots.entry(index).or_default()
    }

    /// Places `instructions` before instruction `index`; an `index` equal to
    /// the instruction count appends them. Branches to `index` still reach the
    /// original instruction, skipping the new code.
    pub fn insert_before(
        &mut self,
        index: usize,
        instructions: impl IntoIterator<Item = Instruction>,
    ) -> &mut Self {
        let len = self.body.instructions.len();
        self.slot(index, len).before.extend(instructions);
        self
    }

    /// Places `instructions` at the position of instruction `index`, ahead of
    /// it; an `index` equal to the instruction count appends them. Unlike
    /// [`insert_before`](Self::insert_before), every label to `index` now
    /// names the first of them: a branch to `index` runs the new code and then
    /// the original instruction, a `try` block or handler that started at
    /// `index` starts with the new code, and one that ended at `index` still
    /// ends before it. Code from `insert_before` at the same index comes
    /// first and is still skipped by those labels.
    ///
    /// ```
    /// use hao::dotnet::il::{Instruction, Label, MethodBody, OpCode, Operand};
    ///
    /// // A loop: `nop; br 0`. Count each iteration by code placed at its head.
    /// let mut body = MethodBody {
    ///     instructions: vec![Instruction::simple(OpCode::Nop), Instruction::br(Label(0))],
    ///     ..Default::default()
    /// };
    /// body.edit(|editor| {
    ///     editor.insert_at(0, [Instruction::ldarg(0), Instruction::pop()]);
    /// });
    /// let opcodes: Vec<OpCode> = body.instructions.iter().map(|i| i.opcode).collect();
    /// assert_eq!(opcodes, [OpCode::Ldarg_0, OpCode::Pop, OpCode::Nop, OpCode::Br]);
    /// // The back edge reaches the inserted code.
    /// assert_eq!(body.instructions[3].operand, Operand::Target(Label(0)));
    /// ```
    pub fn insert_at(
        &mut self,
        index: usize,
        instructions: impl IntoIterator<Item = Instruction>,
    ) -> &mut Self {
        let len = self.body.instructions.len();
        self.slot(index, len).at.extend(instructions);
        self
    }

    /// Places `instructions` right after instruction `index` (after its
    /// replacement, if it is replaced). Branches to the next instruction still
    /// reach it, not the new code.
    pub fn insert_after(
        &mut self,
        index: usize,
        instructions: impl IntoIterator<Item = Instruction>,
    ) -> &mut Self {
        let last = self.body.instructions.len().saturating_sub(1);
        self.slot(index, last).after.extend(instructions);
        self
    }

    /// Replaces instruction `index` with `instructions`, replacing any earlier
    /// replacement of it. Branches to it reach the first new instruction; an
    /// empty list removes it.
    pub fn replace(
        &mut self,
        index: usize,
        instructions: impl IntoIterator<Item = Instruction>,
    ) -> &mut Self {
        let last = self.body.instructions.len().saturating_sub(1);
        self.slot(index, last).replacement = Some(instructions.into_iter().collect());
        self
    }

    /// Removes instruction `index`. Branches to it reach the next instruction
    /// of the edited body.
    pub fn remove(&mut self, index: usize) -> &mut Self {
        self.replace(index, [])
    }

    /// Declares a new local of type `ty`, returning its index for
    /// `ldloc`/`stloc` in the inserted code.
    ///
    /// # Panics
    ///
    /// If the body already has 65534 locals, the most a body can declare.
    pub fn declare_local(&mut self, ty: TypeSig) -> u16 {
        let index = next_local_index(self.body.locals.len() + self.new_locals.len());
        self.new_locals.push(ty);
        index
    }

    fn into_edits(self) -> BodyEdits {
        BodyEdits {
            slots: self.slots,
            new_locals: self.new_locals,
        }
    }
}

/// The edits a [`BodyEditor`] recorded, detached from its borrow of the body.
struct BodyEdits {
    slots: BTreeMap<usize, SlotEdit>,
    new_locals: Vec<TypeSig>,
}

impl MethodBody {
    /// Makes many inserts, replacements and removals in one pass: `edits`
    /// records them on a [`BodyEditor`] against the current instruction
    /// indices, then the body is rebuilt once with every label remapped. Use
    /// it instead of [`insert`](Self::insert)/[`remove`](Self::remove) in a
    /// loop, which rewrite the whole body per call.
    pub fn edit<R>(&mut self, edits: impl FnOnce(&mut BodyEditor<'_>) -> R) -> R {
        let (result, recorded) = {
            let mut editor = BodyEditor::new(self);
            let result = edits(&mut editor);
            (result, editor.into_edits())
        };
        self.apply_edits(recorded);
        result
    }

    fn apply_edits(&mut self, edits: BodyEdits) {
        self.locals.extend(edits.new_locals);
        if edits.slots.is_empty() {
            return;
        }
        let old_len = self.instructions.len();
        let mut slots = edits.slots;
        let mut original = std::mem::take(&mut self.instructions).into_iter();
        let mut rebuilt = Vec::with_capacity(old_len);
        // `new_index[i]` is where a label to original instruction `i` points.
        let mut new_index = Vec::with_capacity(old_len + 1);
        for index in 0..=old_len {
            let instruction = original.next();
            let Some(mut slot) = slots.remove(&index) else {
                new_index.push(rebuilt.len());
                rebuilt.extend(instruction);
                continue;
            };
            rebuilt.append(&mut slot.before);
            new_index.push(rebuilt.len());
            rebuilt.append(&mut slot.at);
            match slot.replacement {
                Some(mut replacement) => rebuilt.append(&mut replacement),
                None => rebuilt.extend(instruction),
            }
            rebuilt.append(&mut slot.after);
        }
        let past_end = rebuilt.len();
        self.instructions = rebuilt;
        let remap = |label: usize| match new_index.get(label) {
            Some(&index) => index,
            // An out-of-range label stays out of range by the same distance.
            None => label - old_len + past_end,
        };
        // Kept and inserted instructions alike name original indices.
        self.remap_labels(remap);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opcodes(body: &MethodBody) -> Vec<OpCode> {
        body.instructions.iter().map(|i| i.opcode).collect()
    }

    fn nop() -> Instruction {
        Instruction::simple(OpCode::Nop)
    }

    /// A body whose instruction `i` is `ldc.i4 i`, ending in `ret`, with a
    /// branch from the start to `target`.
    fn numbered(count: i32, target: usize) -> MethodBody {
        let mut instructions = vec![Instruction::new(OpCode::Br, Operand::Target(Label(target)))];
        instructions.extend((1..count).map(Instruction::ldc_i4));
        instructions.push(Instruction::ret());
        MethodBody {
            instructions,
            ..Default::default()
        }
    }

    #[test]
    fn insert_at_takes_over_the_labels_of_its_index() {
        // 0: br 3 | 1: ldc 1 | 2: ldc 2 | 3: ldc 3 | 4: ret, with a `finally`
        // whose `try` is 1..3 and whose handler is 3..4.
        let mut body = numbered(4, 3);
        body.exception_handlers.push(ExceptionHandler {
            kind: HandlerKind::Finally,
            try_start: Label(1),
            try_end: Label(3),
            handler_start: Label(3),
            handler_end: Label(4),
        });
        body.edit(|editor| {
            editor.insert_before(3, [nop()]);
            editor.insert_at(3, [Instruction::simple(OpCode::Ldnull), Instruction::pop()]);
            editor.insert_at(5, [nop()]);
        });
        assert_eq!(
            opcodes(&body),
            [
                OpCode::Br,
                OpCode::Ldc_I4_1,
                OpCode::Ldc_I4_2,
                OpCode::Nop,
                OpCode::Ldnull,
                OpCode::Pop,
                OpCode::Ldc_I4_3,
                OpCode::Ret,
                OpCode::Nop,
            ]
        );
        // The branch and both region boundaries at 3 name the inserted code,
        // past what `insert_before` put there.
        assert_eq!(body.instructions[0].operand, Operand::Target(Label(4)));
        let handler = &body.exception_handlers[0];
        assert_eq!((handler.try_start, handler.try_end), (Label(1), Label(4)));
        assert_eq!(
            (handler.handler_start, handler.handler_end),
            (Label(4), Label(7))
        );
    }

    #[test]
    fn matches_sequential_inserts_and_removes() {
        // The same edits made one by one (from the back, so indices hold) and
        // batched give the same body.
        let mut sequential = numbered(8, 5);
        sequential.exception_handlers.push(ExceptionHandler {
            kind: HandlerKind::Finally,
            try_start: Label(1),
            try_end: Label(4),
            handler_start: Label(4),
            handler_end: Label(9),
        });
        let mut batched = sequential.clone();

        sequential.insert(7, [nop(), nop()]);
        sequential.remove(6);
        sequential.insert(
            4,
            [
                Instruction::simple(OpCode::Ldnull),
                Instruction::simple(OpCode::Pop),
            ],
        );
        sequential.insert(2, [nop()]);

        batched.edit(|editor| {
            editor.insert_after(1, [nop()]);
            editor.insert_before(
                4,
                [
                    Instruction::simple(OpCode::Ldnull),
                    Instruction::simple(OpCode::Pop),
                ],
            );
            editor.remove(6);
            editor.insert_before(7, [nop(), nop()]);
        });
        assert_eq!(batched, sequential);
    }

    #[test]
    fn replacement_takes_branches_and_removal_passes_them_on() {
        let mut body = numbered(4, 2);
        body.instructions
            .push(Instruction::new(OpCode::Br, Operand::Target(Label(3))));
        body.edit(|editor| {
            editor.replace(
                2,
                [
                    Instruction::simple(OpCode::Ldnull),
                    Instruction::simple(OpCode::Pop),
                ],
            );
            editor.remove(3);
            editor.insert_after(3, [Instruction::ldc_i4(9)]);
        });
        assert_eq!(
            opcodes(&body),
            [
                OpCode::Br,
                OpCode::Ldc_I4_1,
                OpCode::Ldnull,
                OpCode::Pop,
                OpCode::Ldc_I4_S,
                OpCode::Ret,
                OpCode::Br
            ]
        );
        // To the replacement's first instruction.
        assert_eq!(body.instructions[0].operand, Operand::Target(Label(2)));
        // From the removed instruction to the code inserted after it.
        assert_eq!(body.instructions[6].operand, Operand::Target(Label(4)));
    }

    #[test]
    fn inserted_branches_name_original_indices() {
        let mut body = numbered(3, 1);
        body.edit(|editor| {
            // Jump over the inserted `nop` to the original instruction 2.
            editor.insert_before(
                2,
                [
                    Instruction::new(OpCode::Br, Operand::Target(Label(2))),
                    nop(),
                ],
            );
        });
        assert_eq!(body.instructions[2].operand, Operand::Target(Label(4)));
        assert_eq!(body.instructions[4], Instruction::ldc_i4(2));
    }

    #[test]
    fn appends_at_the_end_and_remaps_end_labels_and_debug_info() {
        let mut body = numbered(2, 2);
        body.exception_handlers.push(ExceptionHandler {
            kind: HandlerKind::Fault,
            try_start: Label(0),
            try_end: Label(1),
            handler_start: Label(1),
            handler_end: Label(3),
        });
        body.debug = Some(MethodDebug {
            sequence_points: vec![SequencePoint::hidden(2)],
            scopes: vec![LocalScope {
                start: 0,
                end: 3,
                locals: Vec::new(),
            }],
            ..Default::default()
        });
        let local = body.edit(|editor| {
            editor.insert_before(1, [nop()]);
            editor.insert_before(3, [nop()]);
            editor.declare_local(TypeSig::INT32)
        });
        assert_eq!(local, 0);
        assert_eq!(body.locals, [TypeSig::INT32]);
        assert_eq!(body.instructions.len(), 5);
        let handler = &body.exception_handlers[0];
        assert_eq!((handler.try_end, handler.handler_end), (Label(2), Label(5)));
        let debug = body.debug.as_ref().unwrap();
        assert_eq!(debug.sequence_points[0].instruction, 3);
        assert_eq!((debug.scopes[0].start, debug.scopes[0].end), (0, 5));
    }

    #[test]
    fn insert_before_and_after_match_insert() {
        let mut body = numbered(3, 2);
        let mut expected = body.clone();
        body.insert_after(1, [nop()]);
        body.insert_before(0, [nop()]);
        expected.insert(2, [nop()]);
        expected.insert(0, [nop()]);
        assert_eq!(body, expected);
    }

    #[test]
    #[should_panic(expected = "past the body")]
    fn rejects_indices_past_the_end() {
        numbered(2, 1).edit(|editor| {
            editor.insert_after(3, [nop()]);
        });
    }
}
