//! A mutable basic-block graph over a [`hao`] method body.
//!
//! Deobfuscation (control-flow restoration, dead-code removal, value recovery)
//! is far easier on a block graph than on a flat instruction list, so the engine
//! converts each [`MethodBody`] into [`Blocks`], rewrites it, and converts back.
//!
//! The model follows de4dot's `de4dot.blocks`: a method is a list of [`Block`]s,
//! each ending in at most one control-flow instruction, with explicit `targets`
//! and `fall_through` edges (and `sources` for predecessors). Branch *operands*
//! are recomputed from the edges on [`Blocks::to_body`], so moving, merging or
//! deleting blocks keeps the IL correct — you never touch raw instruction
//! indices.
//!
//! Exception-handler regions are preserved by recording their boundaries as
//! block references and re-materializing them on `to_body`.

use hao::dotnet::entries::TypeDefOrRef;
use hao::dotnet::il::{
    ExceptionHandler, FlowControl, HandlerKind, Instruction, Label, MethodBody, Operand,
};
use hao::dotnet::signature::TypeSig;

/// Index of a [`Block`] within [`Blocks::blocks`]. A value equal to the number
/// of blocks is the "one past the end" sentinel used by exception-handler end
/// boundaries (which are half-open).
pub type BlockId = usize;

/// A basic block: a straight-line run of instructions with its outgoing edges.
#[derive(Debug, Clone)]
pub struct Block {
    /// The block's instructions. If the block ends in a conditional branch or a
    /// `switch`, that is the last instruction; an unconditional `br`/`leave` is
    /// kept too (its destination lives in [`targets`](Self::targets)).
    pub instructions: Vec<Instruction>,
    /// The block entered by falling off the end — the next-instruction edge, the
    /// not-taken side of a conditional branch, or a `switch`'s default.
    pub fall_through: Option<BlockId>,
    /// Explicit branch destinations: the taken edge of a conditional branch, the
    /// target of an unconditional branch/leave, or every case of a `switch`.
    pub targets: Vec<BlockId>,
    /// Predecessors, i.e. every block with an edge into this one.
    pub sources: Vec<BlockId>,
}

#[derive(Debug, Clone)]
enum HandlerClause {
    Catch(TypeDefOrRef),
    Filter(BlockId),
    Finally,
    Fault,
}

/// An exception-handler region, with its boundaries as block references.
#[derive(Debug, Clone)]
struct Handler {
    clause: HandlerClause,
    try_start: BlockId,
    try_end: BlockId,
    handler_start: BlockId,
    handler_end: BlockId,
}

/// A method body as a basic-block graph.
#[derive(Debug, Clone)]
pub struct Blocks {
    /// The blocks, in their original layout order; `blocks[0]` is the entry.
    pub blocks: Vec<Block>,
    /// Local variable types (unchanged from the body).
    pub locals: Vec<TypeSig>,
    /// Whether locals start zeroed.
    pub init_locals: bool,
    handlers: Vec<Handler>,
}

impl Blocks {
    /// Builds the block graph for a method body.
    pub fn from_body(body: &MethodBody) -> Self {
        let instrs = &body.instructions;
        let n = instrs.len();

        // 1. Find block leaders: index 0, every branch/switch target, the
        //    instruction after any branch/return/throw, and every EH boundary.
        let mut leader = vec![false; n];
        let mark = |leader: &mut [bool], idx: usize| {
            if idx < n {
                leader[idx] = true;
            }
        };
        if n > 0 {
            leader[0] = true;
        }
        for (i, insn) in instrs.iter().enumerate() {
            match insn.opcode.flow_control() {
                FlowControl::Branch | FlowControl::CondBranch => {
                    match &insn.operand {
                        Operand::Target(t) => mark(&mut leader, t.0),
                        Operand::Switch(ts) => {
                            for t in ts {
                                mark(&mut leader, t.0);
                            }
                        }
                        _ => {}
                    }
                    mark(&mut leader, i + 1);
                }
                FlowControl::Return | FlowControl::Throw => mark(&mut leader, i + 1),
                _ => {}
            }
        }
        for eh in &body.exception_handlers {
            for l in [eh.try_start, eh.try_end, eh.handler_start, eh.handler_end] {
                mark(&mut leader, l.0);
            }
            if let HandlerKind::Filter(f) = eh.kind {
                mark(&mut leader, f.0);
            }
        }

        // 2. Map each instruction index to its block id, and record block starts.
        let mut block_of = vec![0usize; n];
        let mut starts = Vec::new();
        let mut cur = 0usize;
        for (i, &is_leader) in leader.iter().enumerate() {
            if is_leader {
                if i != 0 {
                    cur += 1;
                }
                starts.push(i);
            }
            block_of[i] = cur;
        }
        let num_blocks = starts.len();
        // An index of `n` (one past the end) maps to the sentinel block id.
        let block_at = |idx: usize| -> BlockId {
            if idx < n {
                block_of[idx]
            } else {
                num_blocks
            }
        };

        // 3. Build blocks with their fall-through / target edges.
        let mut blocks: Vec<Block> = Vec::with_capacity(num_blocks);
        for (k, &start) in starts.iter().enumerate() {
            let end = starts.get(k + 1).copied().unwrap_or(n);
            let instructions = instrs[start..end].to_vec();
            let last = instructions.last().expect("non-empty block");
            let mut targets = Vec::new();
            let fall_through = match last.opcode.flow_control() {
                FlowControl::Branch => {
                    if let Operand::Target(t) = &last.operand {
                        targets.push(block_at(t.0));
                    }
                    None
                }
                FlowControl::CondBranch => {
                    match &last.operand {
                        Operand::Switch(ts) => {
                            targets = ts.iter().map(|t| block_at(t.0)).collect();
                        }
                        Operand::Target(t) => targets.push(block_at(t.0)),
                        _ => {}
                    }
                    (end < n).then(|| block_at(end))
                }
                FlowControl::Return | FlowControl::Throw => None,
                _ => (end < n).then(|| block_at(end)),
            };
            blocks.push(Block {
                instructions,
                fall_through,
                targets,
                sources: Vec::new(),
            });
        }

        // 4. Fill in predecessor edges.
        for k in 0..blocks.len() {
            let succs: Vec<BlockId> = blocks[k]
                .fall_through
                .into_iter()
                .chain(blocks[k].targets.iter().copied())
                .collect();
            for s in succs {
                if let Some(b) = blocks.get_mut(s) {
                    if !b.sources.contains(&k) {
                        b.sources.push(k);
                    }
                }
            }
        }

        // 5. Record exception handlers as block references.
        let handlers = body
            .exception_handlers
            .iter()
            .map(|eh| Handler {
                clause: match &eh.kind {
                    HandlerKind::Catch(t) => HandlerClause::Catch(t.clone()),
                    HandlerKind::Filter(f) => HandlerClause::Filter(block_at(f.0)),
                    HandlerKind::Finally => HandlerClause::Finally,
                    HandlerKind::Fault => HandlerClause::Fault,
                },
                try_start: block_at(eh.try_start.0),
                try_end: block_at(eh.try_end.0),
                handler_start: block_at(eh.handler_start.0),
                handler_end: block_at(eh.handler_end.0),
            })
            .collect();

        Self {
            blocks,
            locals: body.locals.clone(),
            init_locals: body.init_locals,
            handlers,
        }
    }

    /// Flattens the graph back into a method body, recomputing branch operands
    /// and exception-handler ranges from the block edges.
    ///
    /// Blocks are laid out in id order; for now this assumes each block's
    /// `fall_through` is the physically next block (true for an unmutated graph
    /// and for in-place edits that preserve order). Reordering/removal that
    /// breaks contiguity will be handled by synthesizing `br`s in a later pass.
    pub fn to_body(&self) -> MethodBody {
        let mut start = Vec::with_capacity(self.blocks.len() + 1);
        let mut acc = 0usize;
        for b in &self.blocks {
            start.push(acc);
            acc += b.instructions.len();
        }
        let total = acc;
        let label_of = |bid: BlockId| -> Label { Label(start.get(bid).copied().unwrap_or(total)) };

        let mut out = Vec::with_capacity(total);
        for b in &self.blocks {
            let mut instructions = b.instructions.clone();
            if let Some(last) = instructions.last_mut() {
                match last.opcode.flow_control() {
                    FlowControl::Branch => {
                        if let Some(&t) = b.targets.first() {
                            last.operand = Operand::Target(label_of(t));
                        }
                    }
                    FlowControl::CondBranch => match last.operand {
                        Operand::Switch(_) => {
                            last.operand =
                                Operand::Switch(b.targets.iter().map(|&t| label_of(t)).collect());
                        }
                        _ => {
                            if let Some(&t) = b.targets.first() {
                                last.operand = Operand::Target(label_of(t));
                            }
                        }
                    },
                    _ => {}
                }
            }
            out.extend(instructions);
        }

        let exception_handlers = self
            .handlers
            .iter()
            .map(|h| ExceptionHandler {
                kind: match &h.clause {
                    HandlerClause::Catch(t) => HandlerKind::Catch(t.clone()),
                    HandlerClause::Filter(b) => HandlerKind::Filter(label_of(*b)),
                    HandlerClause::Finally => HandlerKind::Finally,
                    HandlerClause::Fault => HandlerKind::Fault,
                },
                try_start: label_of(h.try_start),
                try_end: label_of(h.try_end),
                handler_start: label_of(h.handler_start),
                handler_end: label_of(h.handler_end),
            })
            .collect();

        MethodBody {
            max_stack: 0,
            init_locals: self.init_locals,
            locals: self.locals.clone(),
            instructions: out,
            exception_handlers,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hao::dotnet::il::{Emitter, OpCode};

    #[test]
    fn round_trips_conditional() {
        // if (arg0) return 1; else return 0;
        let body = Emitter::build(|e| {
            let els = e.label();
            e.ldarg(0);
            e.branch(OpCode::Brfalse, els);
            e.ldc_i4(1);
            e.ret();
            e.mark(els);
            e.ldc_i4(0);
            e.ret();
        });

        let blocks = Blocks::from_body(&body);
        // entry (ldarg;brfalse), then-return, else-return.
        assert_eq!(blocks.blocks.len(), 3);
        let entry = &blocks.blocks[0];
        assert_eq!(entry.targets, vec![2]); // taken -> else block
        assert_eq!(entry.fall_through, Some(1)); // not-taken -> then block
        assert_eq!(blocks.blocks[2].sources, vec![0]);

        let round = blocks.to_body();
        assert_eq!(round.instructions, body.instructions);
        assert_eq!(round.exception_handlers, body.exception_handlers);
    }

    #[test]
    fn round_trips_backward_branch() {
        // while (arg0) {}  -> a self-looping block via a backward branch
        let body = Emitter::build(|e| {
            let top = e.label();
            e.mark(top);
            e.ldarg(0);
            e.branch(OpCode::Brtrue, top);
            e.ret();
        });

        let blocks = Blocks::from_body(&body);
        assert_eq!(blocks.blocks.len(), 2);
        let entry = &blocks.blocks[0];
        assert_eq!(entry.targets, vec![0]); // backward edge to itself
        assert_eq!(entry.fall_through, Some(1));
        assert!(entry.sources.contains(&0)); // self-predecessor

        let round = blocks.to_body();
        assert_eq!(round.instructions, body.instructions);
    }

    #[test]
    fn round_trips_switch() {
        let body = Emitter::build(|e| {
            let a = e.label();
            let b = e.label();
            e.ldarg(0);
            e.switch(vec![a, b]);
            e.ldc_i4(-1);
            e.ret();
            e.mark(a);
            e.ldc_i4(10);
            e.ret();
            e.mark(b);
            e.ldc_i4(20);
            e.ret();
        });

        let blocks = Blocks::from_body(&body);
        let entry = &blocks.blocks[0];
        assert_eq!(entry.targets.len(), 2); // two switch cases
        assert!(entry.fall_through.is_some()); // default falls through

        let round = blocks.to_body();
        assert_eq!(round.instructions, body.instructions);
    }
}
