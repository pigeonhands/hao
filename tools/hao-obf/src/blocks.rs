//! A mutable basic-block view over a hao [`MethodBody`].
//!
//! [`Cfg::parse`] splits a body into basic blocks, honoring exception-handler
//! region boundaries, and [`Cfg::generate`] lays the blocks back out in a given
//! order, inserting fall-through branches and recomputing every branch target
//! and exception-handler boundary. Control-flow obfuscation builds on this.
//!
//! The key simplification: in hao a [`Label`] is an instruction index, and every
//! branch target is a block leader. So regeneration maps each block's original
//! start index to its new start index and rewrites *all* `Target`/`Switch`
//! operands and handler boundaries through that one map — no per-terminator
//! special-casing.

use std::collections::BTreeSet;

use hao::prelude::*;

/// A maximal run of instructions with a single entry and (apart from the last
/// instruction) no branches in or out.
#[derive(Debug, Clone)]
pub struct BasicBlock {
    /// The block's instructions, verbatim. Branch operands still refer to the
    /// original body's instruction indices until [`Cfg::generate`] remaps them.
    pub instructions: Vec<Instruction>,
    /// Original start index in the source body (also the block's label target).
    orig_start: usize,
    /// Whether control can leave this block by falling into the next one (its
    /// terminator is not an unconditional branch, return or throw).
    falls_through: bool,
}

impl BasicBlock {
    /// The block's original start index (its branch-target label in the source).
    pub fn orig_start(&self) -> usize {
        self.orig_start
    }

    /// Whether the block falls through to its original successor.
    pub fn falls_through(&self) -> bool {
        self.falls_through
    }
}

/// A basic-block decomposition of a method body.
#[derive(Debug, Clone)]
pub struct Cfg {
    blocks: Vec<BasicBlock>,
    handlers: Vec<ExceptionHandler>,
    locals: Vec<TypeSig>,
    init_locals: bool,
    max_stack: u16,
    orig_len: usize,
}

impl Cfg {
    /// Splits `body` into basic blocks.
    pub fn parse(body: &MethodBody) -> Self {
        let instructions = &body.instructions;
        let len = instructions.len();

        // Leaders: the first instruction of every basic block.
        let mut leaders: BTreeSet<usize> = BTreeSet::new();
        if len > 0 {
            leaders.insert(0);
        }
        for (i, instr) in instructions.iter().enumerate() {
            match &instr.operand {
                Operand::Target(l) => {
                    leaders.insert(l.0);
                    if i + 1 < len {
                        leaders.insert(i + 1);
                    }
                }
                Operand::Switch(targets) => {
                    for l in targets {
                        leaders.insert(l.0);
                    }
                    if i + 1 < len {
                        leaders.insert(i + 1);
                    }
                }
                _ => {
                    if matches!(
                        instr.opcode.flow_control(),
                        FlowControl::Return | FlowControl::Throw | FlowControl::Branch
                    ) && i + 1 < len
                    {
                        leaders.insert(i + 1);
                    }
                }
            }
        }
        // Exception-handler region boundaries must align to block boundaries.
        for h in &body.exception_handlers {
            for label in [h.try_start, h.try_end, h.handler_start, h.handler_end] {
                if label.0 < len {
                    leaders.insert(label.0);
                }
            }
            if let HandlerKind::Filter(l) = h.kind {
                if l.0 < len {
                    leaders.insert(l.0);
                }
            }
        }

        let starts: Vec<usize> = leaders.into_iter().collect();
        let mut blocks = Vec::with_capacity(starts.len());
        for (idx, &start) in starts.iter().enumerate() {
            let end = starts.get(idx + 1).copied().unwrap_or(len);
            let slice = instructions[start..end].to_vec();
            let falls_through = match slice.last() {
                Some(last) => !matches!(
                    last.opcode.flow_control(),
                    FlowControl::Branch | FlowControl::Return | FlowControl::Throw
                ),
                None => false,
            };
            blocks.push(BasicBlock {
                instructions: slice,
                orig_start: start,
                falls_through,
            });
        }

        Cfg {
            blocks,
            handlers: body.exception_handlers.clone(),
            locals: body.locals.clone(),
            init_locals: body.init_locals,
            max_stack: body.max_stack,
            orig_len: len,
        }
    }

    /// The blocks, in original order.
    pub fn blocks(&self) -> &[BasicBlock] {
        &self.blocks
    }

    /// The number of blocks.
    pub fn len(&self) -> usize {
        self.blocks.len()
    }

    /// Whether there are no blocks.
    pub fn is_empty(&self) -> bool {
        self.blocks.is_empty()
    }

    /// Regenerates a body with the blocks laid out in `order` (a permutation of
    /// block indices). `order[0]` must be `0` so the method still begins at its
    /// entry. Fall-through edges that are no longer physically adjacent get an
    /// explicit `br`; all branch targets and handler boundaries are recomputed.
    pub fn generate(&self, order: &[usize]) -> MethodBody {
        assert_eq!(
            order.len(),
            self.blocks.len(),
            "order must cover all blocks"
        );
        assert_eq!(
            order.first().copied(),
            Some(0),
            "entry block must stay first"
        );

        let n = self.blocks.len();

        // Position of each block within `order`.
        let mut layout_pos = vec![0usize; n];
        for (pos, &b) in order.iter().enumerate() {
            layout_pos[b] = pos;
        }

        // Does the block at layout position `pos` need a trailing `br`?
        let needs_br = |pos: usize| -> bool {
            let b = order[pos];
            if !self.blocks[b].falls_through {
                return false;
            }
            let successor = b + 1; // fall-through target in original order
            if successor >= n {
                return false; // no successor to branch to (invalid input)
            }
            // No br needed if the successor is the very next block laid out.
            order.get(pos + 1).copied() != Some(successor)
        };

        // New start index of each block, accounting for inserted branches.
        let mut new_start_by_block = vec![0usize; n];
        let mut cursor = 0usize;
        for (pos, &b) in order.iter().enumerate() {
            new_start_by_block[b] = cursor;
            cursor += self.blocks[b].instructions.len();
            if needs_br(pos) {
                cursor += 1;
            }
        }
        let new_len = cursor;

        let remap = |i: usize| -> usize {
            if i >= self.orig_len {
                new_len
            } else {
                new_start_by_block[self.block_at_start(i)]
            }
        };

        // Emit instructions.
        let mut out = Vec::with_capacity(new_len);
        for (pos, &b) in order.iter().enumerate() {
            for instr in &self.blocks[b].instructions {
                out.push(remap_instruction(instr, &remap));
            }
            if needs_br(pos) {
                let successor = b + 1;
                out.push(Instruction::new(
                    OpCode::Br,
                    Operand::Target(Label(new_start_by_block[successor])),
                ));
            }
        }

        // Remap handler boundaries.
        let handlers = self
            .handlers
            .iter()
            .map(|h| ExceptionHandler {
                kind: match &h.kind {
                    HandlerKind::Filter(l) => HandlerKind::Filter(Label(remap(l.0))),
                    other => other.clone(),
                },
                try_start: Label(remap(h.try_start.0)),
                try_end: Label(remap(h.try_end.0)),
                handler_start: Label(remap(h.handler_start.0)),
                handler_end: Label(remap(h.handler_end.0)),
            })
            .collect();

        MethodBody {
            instructions: out,
            exception_handlers: handlers,
            locals: self.locals.clone(),
            init_locals: self.init_locals,
            max_stack: self.max_stack,
            // The body is rebuilt from blocks, so any original sequence points
            // and scopes no longer map; drop the debug info.
            debug: None,
        }
    }

    /// Regenerates the body unchanged (blocks in original order). A round-trip
    /// identity: the result equals the parsed body.
    pub fn generate_identity(&self) -> MethodBody {
        let order: Vec<usize> = (0..self.blocks.len()).collect();
        self.generate(&order)
    }

    /// Regenerates the body with each block's instructions **replaced** by the
    /// matching entry in `new_blocks` (same block order), appending `extra_locals`
    /// to the locals table. Branch targets and handler boundaries are recomputed
    /// for the new block lengths exactly as [`generate`] does.
    ///
    /// Block order is the identity, so fall-through successors stay adjacent and
    /// no `br` is inserted. The caller must preserve each block's single entry and
    /// its terminator (a block's interior has no branch targets of its own), and
    /// may reference locals `self.locals.len() .. + extra_locals.len()` — the slots
    /// `extra_locals` adds.
    pub fn generate_with(
        &self,
        new_blocks: &[Vec<Instruction>],
        extra_locals: &[TypeSig],
    ) -> MethodBody {
        assert_eq!(
            new_blocks.len(),
            self.blocks.len(),
            "one instruction list per block"
        );
        let n = self.blocks.len();

        // New start index of each block, from the replacement lengths.
        let mut new_start_by_block = vec![0usize; n];
        let mut cursor = 0usize;
        for (b, instrs) in new_blocks.iter().enumerate() {
            new_start_by_block[b] = cursor;
            cursor += instrs.len();
        }
        let new_len = cursor;

        let remap = |i: usize| -> usize {
            if i >= self.orig_len {
                new_len
            } else {
                new_start_by_block[self.block_at_start(i)]
            }
        };

        let mut out = Vec::with_capacity(new_len);
        for instrs in new_blocks {
            for instr in instrs {
                out.push(remap_instruction(instr, &remap));
            }
        }

        let handlers = self
            .handlers
            .iter()
            .map(|h| ExceptionHandler {
                kind: match &h.kind {
                    HandlerKind::Filter(l) => HandlerKind::Filter(Label(remap(l.0))),
                    other => other.clone(),
                },
                try_start: Label(remap(h.try_start.0)),
                try_end: Label(remap(h.try_end.0)),
                handler_start: Label(remap(h.handler_start.0)),
                handler_end: Label(remap(h.handler_end.0)),
            })
            .collect();

        let mut locals = self.locals.clone();
        locals.extend_from_slice(extra_locals);

        MethodBody {
            instructions: out,
            exception_handlers: handlers,
            locals,
            init_locals: self.init_locals || !extra_locals.is_empty(),
            max_stack: self.max_stack,
            // The body is rebuilt from blocks, so any original sequence points
            // and scopes no longer map; drop the debug info.
            debug: None,
        }
    }

    /// The block index whose original start is `index`, if any.
    pub fn block_starting_at(&self, index: usize) -> Option<usize> {
        self.blocks
            .binary_search_by_key(&index, |b| b.orig_start)
            .ok()
    }

    /// The index of the block whose original start is `start`.
    fn block_at_start(&self, start: usize) -> usize {
        // Blocks are in original order, so binary search by `orig_start`.
        self.blocks
            .binary_search_by_key(&start, |b| b.orig_start)
            .expect("branch target is a block leader")
    }
}

/// Clones `instr`, mapping any branch-target labels with `remap`.
fn remap_instruction(instr: &Instruction, remap: &impl Fn(usize) -> usize) -> Instruction {
    let operand = match &instr.operand {
        Operand::Target(l) => Operand::Target(Label(remap(l.0))),
        Operand::Switch(targets) => {
            Operand::Switch(targets.iter().map(|l| Label(remap(l.0))).collect())
        }
        other => other.clone(),
    };
    Instruction {
        opcode: instr.opcode,
        operand,
    }
}
