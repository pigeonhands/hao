//! [`MethodBody::insert_with`]: splice a freshly emitted fragment into a body,
//! carrying over the locals, branch labels and exception handlers the fragment
//! declared — the safe way to inject code that [`prefix`](MethodBody::prefix)
//! (which takes only an instruction list) cannot.

use super::{Emitter, MethodBody};

impl MethodBody {
    /// Emits a fragment with `emit` and splices it in before instruction
    /// `index`, returning whatever `emit` returned.
    ///
    /// Unlike [`insert`](Self::insert), which takes a bare instruction list,
    /// the fragment may declare locals and branch to its own labels: the
    /// emitter it is handed already holds this body's locals (so new ones get
    /// fresh slots), and its instructions, exception handlers and debug info
    /// are relocated to the splice point. Branches and exception ranges of the
    /// original body that pointed at `index` or later keep pointing at the same
    /// instructions, and a label the fragment marks at its own end lands on the
    /// original instruction at `index` (so a fragment that falls through
    /// continues into the original code). `index` equal to the instruction
    /// count appends.
    ///
    /// This is what [`il_emit!`](crate::il_emit) is built on — it emits the
    /// `managed_body!` statement language into the fragment emitter.
    ///
    /// ```
    /// use hao::dotnet::il::{Instruction, MethodBody, OpCode};
    /// use hao::dotnet::signature::TypeSig;
    ///
    /// // int f(int a) { return a; }  →  prepend  `int t = a + 1; a = t;`
    /// let mut body = MethodBody {
    ///     instructions: vec![Instruction::ldarg(0), Instruction::ret()],
    ///     ..Default::default()
    /// };
    /// body.insert_with(0, |e| {
    ///     let t = e.declare_local(TypeSig::INT32);
    ///     e.ldarg(0).ldc_i4(1).op(OpCode::Add).stloc(t);
    ///     e.ldloc(t).starg(0);
    /// });
    /// // The new local got a slot past the body's (none here → slot 0).
    /// assert_eq!(body.locals, vec![TypeSig::INT32]);
    /// assert_eq!(body.instructions.last().unwrap().opcode, OpCode::Ret);
    /// ```
    pub fn insert_with<R>(&mut self, index: usize, emit: impl FnOnce(&mut Emitter) -> R) -> R {
        let mut emitter = Emitter::with_locals(self.locals.clone());
        let result = emit(&mut emitter);
        let mut fragment = emitter.finish();

        // Locals the fragment declared past the seed are the genuinely new ones.
        let new_locals = fragment.locals.split_off(self.locals.len());

        // Move the fragment's own labels (instruction operands, handler ranges
        // and debug points) to where it will sit once spliced at `index`.
        fragment.remap_labels(|label| label + index);

        let MethodBody {
            init_locals,
            instructions,
            exception_handlers,
            debug,
            ..
        } = fragment;

        // Splice the instructions; `insert` shifts this body's own labels at or
        // after `index` past the new code.
        self.insert(index, instructions);

        self.locals.extend(new_locals);
        self.init_locals |= init_locals;

        // Handlers are innermost-first: the fragment's go ahead of the body's.
        if !exception_handlers.is_empty() {
            let mut handlers = exception_handlers;
            handlers.append(&mut self.exception_handlers);
            self.exception_handlers = handlers;
        }

        // Carry over any debug info the fragment emitted (already relocated).
        if let Some(fragment_debug) = debug {
            match &mut self.debug {
                Some(body_debug) => {
                    body_debug
                        .sequence_points
                        .extend(fragment_debug.sequence_points);
                    body_debug.scopes.extend(fragment_debug.scopes);
                    body_debug.document = body_debug.document.take().or(fragment_debug.document);
                }
                None => self.debug = Some(fragment_debug),
            }
        }

        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dotnet::il::{ExceptionHandler, HandlerKind, Instruction, Label, OpCode, Operand};
    use crate::dotnet::signature::TypeSig;

    fn opcodes(body: &MethodBody) -> Vec<OpCode> {
        body.instructions.iter().map(|i| i.opcode).collect()
    }

    #[test]
    fn new_locals_get_slots_past_the_body() {
        let mut body = MethodBody {
            locals: vec![TypeSig::INT32],
            instructions: vec![Instruction::ret()],
            init_locals: true,
            ..Default::default()
        };
        body.insert_with(0, |e| {
            // Two fresh locals: they must land at slots 1 and 2, not 0/1.
            let a = e.declare_local(TypeSig::INT32);
            let b = e.declare_local(TypeSig::INT32);
            assert_eq!((a, b), (1, 2));
            e.ldc_i4(7).stloc(a);
            e.ldloc(a).stloc(b);
        });
        assert_eq!(body.locals.len(), 3);
        assert_eq!(opcodes(&body).last(), Some(&OpCode::Ret));
    }

    #[test]
    fn a_fragment_loop_resolves_its_own_branches() {
        // Original: `ret`. Prepend a counted loop that branches to its own top.
        let mut body = MethodBody {
            instructions: vec![Instruction::ret()],
            ..Default::default()
        };
        body.insert_with(0, |e| {
            let i = e.declare_local(TypeSig::INT32);
            let top = e.label();
            let done = e.label();
            e.ldc_i4(0).stloc(i);
            e.mark(top);
            e.ldloc(i).ldc_i4(3).branch(OpCode::Bge, done);
            e.ldloc(i).ldc_i4(1).op(OpCode::Add).stloc(i);
            e.branch(OpCode::Br, top);
            e.mark(done);
        });
        // The back-edge and the exit both target instructions inside the
        // fragment, i.e. indices below the original `ret` (now last).
        let ret = body.instructions.len() - 1;
        for instruction in &body.instructions {
            if let Operand::Target(Label(target)) = instruction.operand {
                assert!(target <= ret, "branch target {target} escapes the body");
            }
        }
        assert_eq!(opcodes(&body).last(), Some(&OpCode::Ret));
    }

    #[test]
    fn body_branches_past_the_splice_still_reach_their_instruction() {
        // `br 2; nop; ret` — the branch to the `ret` must survive a prefix.
        let mut body = MethodBody {
            instructions: vec![
                Instruction::new(OpCode::Br, Operand::Target(Label(2))),
                Instruction::simple(OpCode::Nop),
                Instruction::ret(),
            ],
            ..Default::default()
        };
        body.insert_with(1, |e| {
            e.op(OpCode::Nop);
        });
        // One instruction was inserted before index 1, so the `ret` moved from
        // 2 to 3 and the branch follows it.
        assert_eq!(body.instructions[0].operand, Operand::Target(Label(3)));
        assert_eq!(body.instructions.last().unwrap().opcode, OpCode::Ret);
    }

    #[test]
    fn a_fragment_try_block_is_recorded_innermost_first() {
        // The body already has one handler; the fragment adds a nested one,
        // which must sort ahead of it.
        let mut body = MethodBody {
            instructions: vec![Instruction::simple(OpCode::Nop), Instruction::ret()],
            exception_handlers: vec![ExceptionHandler {
                kind: HandlerKind::Finally,
                try_start: Label(0),
                try_end: Label(1),
                handler_start: Label(1),
                handler_end: Label(2),
            }],
            ..Default::default()
        };
        body.insert_with(0, |e| {
            e.try_finally(
                |e| {
                    e.op(OpCode::Nop);
                },
                |e| {
                    e.op(OpCode::Nop);
                },
            );
        });
        assert_eq!(body.exception_handlers.len(), 2);
        // The fragment's region comes first and lies entirely before the
        // original body's region (which the splice pushed later).
        let (first, second) = (&body.exception_handlers[0], &body.exception_handlers[1]);
        assert!(first.handler_end.0 <= second.try_start.0);
    }
}
