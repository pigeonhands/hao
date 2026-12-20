//! A mutable basic-block graph over a [`hao`] method body.
//!
//! Deobfuscation (control-flow restoration, dead-code removal, value recovery)
//! is far easier on a block graph than on a flat instruction list, so the engine
//! converts each [`MethodBody`] into [`Blocks`], rewrites it, and converts back.
//!
//! A method is a list of [`Block`]s,
//! each ending in at most one control-flow instruction, with explicit `targets`
//! and `fall_through` edges (and `sources` for predecessors). Branch *operands*
//! are recomputed from the edges on [`Blocks::to_body`], so moving, merging or
//! deleting blocks keeps the IL correct — you never touch raw instruction
//! indices.
//!
//! Exception-handler regions are preserved by recording their boundaries as
//! block references and re-materializing them on `to_body`.

use std::collections::HashSet;

use hao::dotnet::entries::{Method, TypeDefOrRef};
use hao::dotnet::il::{
    ExceptionHandler, FlowControl, HandlerKind, Instruction, Label, MethodBody, OpCode, Operand,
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

/// What the evaluation stack holds where an exception handler starts (see
/// [`Blocks::handler_entries`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandlerEntryStack {
    /// The exception object, at a `catch` handler or a filter.
    Exception,
    /// Nothing, at a `finally` or `fault` handler.
    Empty,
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
    /// The argument types in `ldarg` numbering (`this` first, for an instance
    /// method), when the method is known: [`from_body`](Self::from_body)
    /// leaves it `None`, [`with_arg_types`](Self::with_arg_types) fills it in. A
    /// block hook that needs an argument's type treats `None` as unknown.
    pub arg_types: Option<Vec<TypeSig>>,
    handlers: Vec<Handler>,
    /// The fixpoints over these blocks that stopped at their round limit.
    round_limits_hit: Vec<&'static str>,
}

/// How many rounds a fixpoint over one method's blocks may take before it
/// stops: far more than any real input needs, so reaching it means the
/// rewrites oscillate (or the input is built to make them), and the method
/// is left as the last round produced. Recorded with
/// [`Blocks::note_round_limit`].
pub const FIXPOINT_ROUND_LIMIT: usize = 64;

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

        // 4. Fill in predecessor edges. A per-block `seen` set dedups in O(1): a
        //    flattened dispatcher has one block with D predecessors, so the linear
        //    `sources.contains` scan would be O(D²).
        let mut seen: Vec<HashSet<BlockId>> = vec![HashSet::new(); num_blocks];
        for k in 0..blocks.len() {
            let succs: Vec<BlockId> = blocks[k]
                .fall_through
                .into_iter()
                .chain(blocks[k].targets.iter().copied())
                .collect();
            for s in succs {
                if s < num_blocks && seen[s].insert(k) {
                    blocks[s].sources.push(k);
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
            arg_types: None,
            handlers,
            round_limits_hit: Vec::new(),
        }
    }

    /// Records that the fixpoint named `fixpoint` stopped at
    /// [`FIXPOINT_ROUND_LIMIT`] rather than settling.
    pub fn note_round_limit(&mut self, fixpoint: &'static str) {
        if !self.round_limits_hit.contains(&fixpoint) {
            self.round_limits_hit.push(fixpoint);
        }
    }

    /// The fixpoints over these blocks that stopped at their round limit (see
    /// [`note_round_limit`](Self::note_round_limit)).
    pub fn round_limits_hit(&self) -> &[&'static str] {
        &self.round_limits_hit
    }

    /// Records the argument types of the method these blocks belong to (see
    /// [`method_arg_types`]), so block hooks can type its arguments.
    pub fn with_arg_types(mut self, arg_types: Vec<TypeSig>) -> Self {
        self.arg_types = Some(arg_types);
        self
    }

    /// Flattens the graph back into a method body, recomputing branch operands
    /// and exception-handler ranges from the block edges.
    ///
    /// Blocks are laid out in id order. A `br` is synthesized whenever a block's
    /// `fall_through` is not the physically next block (which removal/reordering
    /// can cause), so the graph need not stay contiguous.
    pub fn to_body(&self) -> MethodBody {
        enum Fix {
            Target(BlockId),
            Switch(Vec<BlockId>),
        }
        let n = self.blocks.len();
        let mut out: Vec<Instruction> = Vec::new();
        let mut start = vec![0usize; n];
        let mut fixups: Vec<(usize, Fix)> = Vec::new();

        for (id, b) in self.blocks.iter().enumerate() {
            start[id] = out.len();
            let count = b.instructions.len();
            for (k, insn) in b.instructions.iter().enumerate() {
                let pos = out.len();
                out.push(insn.clone());
                if k + 1 == count {
                    match insn.opcode.flow_control() {
                        FlowControl::Branch => {
                            if let Some(&t) = b.targets.first() {
                                fixups.push((pos, Fix::Target(t)));
                            }
                        }
                        FlowControl::CondBranch => match insn.operand {
                            Operand::Switch(_) => {
                                fixups.push((pos, Fix::Switch(b.targets.clone())))
                            }
                            _ => {
                                if let Some(&t) = b.targets.first() {
                                    fixups.push((pos, Fix::Target(t)));
                                }
                            }
                        },
                        _ => {}
                    }
                }
            }
            // Synthesize a `br` when the fall-through is not the next block.
            if let Some(j) = b.fall_through {
                if j != id + 1 {
                    let pos = out.len();
                    out.push(Instruction::new(OpCode::Br, Operand::Target(Label(0))));
                    fixups.push((pos, Fix::Target(j)));
                }
            }
        }

        let total = out.len();
        let label_of = |bid: BlockId| -> Label { Label(if bid < n { start[bid] } else { total }) };
        for (pos, fix) in fixups {
            out[pos].operand = match fix {
                Fix::Target(b) => Operand::Target(label_of(b)),
                Fix::Switch(bs) => Operand::Switch(bs.iter().map(|&b| label_of(b)).collect()),
            };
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
            // Block-level reconstruction doesn't carry source debug info.
            debug: None,
        }
    }

    /// The blocks an exception handler starts at — entered by the runtime, not
    /// by an edge — with what the evaluation stack holds there: the exception
    /// object at a `catch` handler and a filter, nothing at a `finally` or
    /// `fault` handler.
    pub fn handler_entries(&self) -> Vec<(BlockId, HandlerEntryStack)> {
        let mut entries = Vec::new();
        for handler in &self.handlers {
            match handler.clause {
                HandlerClause::Catch(_) => {
                    entries.push((handler.handler_start, HandlerEntryStack::Exception));
                }
                HandlerClause::Filter(filter_start) => {
                    entries.push((filter_start, HandlerEntryStack::Exception));
                    entries.push((handler.handler_start, HandlerEntryStack::Exception));
                }
                HandlerClause::Finally | HandlerClause::Fault => {
                    entries.push((handler.handler_start, HandlerEntryStack::Empty));
                }
            }
        }
        entries
    }

    /// Removes blocks unreachable from the entry, renumbering the survivors and
    /// remapping every edge and exception-handler range. Exception handlers are
    /// entered implicitly, so their `try`/`handler`/`filter` entries count as
    /// roots alongside block 0. Returns whether anything was removed.
    pub fn remove_unreachable(&mut self) -> bool {
        let n = self.blocks.len();
        if n == 0 {
            return false;
        }

        let mut reachable = vec![false; n];
        let mut stack = vec![0usize];
        for h in &self.handlers {
            stack.push(h.try_start);
            stack.push(h.handler_start);
            if let HandlerClause::Filter(f) = h.clause {
                stack.push(f);
            }
        }
        while let Some(b) = stack.pop() {
            if b >= n || reachable[b] {
                continue;
            }
            reachable[b] = true;
            let blk = &self.blocks[b];
            for s in blk
                .fall_through
                .into_iter()
                .chain(blk.targets.iter().copied())
            {
                if s < n && !reachable[s] {
                    stack.push(s);
                }
            }
        }
        if reachable.iter().all(|&r| r) {
            return false;
        }

        // old id -> new id (compact, order-preserving); the half-open sentinel
        // `n` and any dropped reference map to the new block count.
        let mut new_id = vec![usize::MAX; n];
        let mut new_n = 0;
        for (old, keep) in reachable.iter().enumerate() {
            if *keep {
                new_id[old] = new_n;
                new_n += 1;
            }
        }
        let remap = |b: BlockId| -> BlockId {
            match new_id.get(b) {
                Some(&m) if m != usize::MAX => m,
                _ => new_n,
            }
        };

        let old_blocks = std::mem::take(&mut self.blocks);
        for (old, blk) in old_blocks.into_iter().enumerate() {
            if !reachable[old] {
                continue;
            }
            self.blocks.push(Block {
                instructions: blk.instructions,
                fall_through: blk.fall_through.map(remap),
                targets: blk.targets.iter().map(|&t| remap(t)).collect(),
                sources: Vec::new(),
            });
        }

        // A region end is half-open: when its block is dropped, the region now
        // ends where the next surviving block starts.
        let remap_end = |b: BlockId| -> BlockId {
            (b..n)
                .find(|&old| reachable[old])
                .map_or(new_n, |old| new_id[old])
        };
        for h in &mut self.handlers {
            h.try_start = remap(h.try_start);
            h.try_end = remap_end(h.try_end);
            h.handler_start = remap(h.handler_start);
            h.handler_end = remap_end(h.handler_end);
            if let HandlerClause::Filter(f) = &mut h.clause {
                *f = remap(*f);
            }
        }

        self.recompute_sources();
        true
    }

    /// Recomputes every block's `sources` set from its outgoing edges.
    pub(crate) fn recompute_sources(&mut self) {
        let n = self.blocks.len();
        for b in &mut self.blocks {
            b.sources.clear();
        }
        // Per-block `seen` set: O(1) dedup instead of an O(preds²) `contains` scan
        // (a flattened dispatcher has a single block with every edge into it).
        let mut seen: Vec<HashSet<BlockId>> = vec![HashSet::new(); n];
        for k in 0..n {
            let succs: Vec<BlockId> = self.blocks[k]
                .fall_through
                .into_iter()
                .chain(self.blocks[k].targets.iter().copied())
                .collect();
            for s in succs {
                if s < n && seen[s].insert(k) {
                    self.blocks[s].sources.push(k);
                }
            }
        }
    }
}

/// The types of `method`'s arguments in `ldarg` numbering: `this` (a
/// reference to its declaring type, by-ref for a value type) for an instance
/// method, then the declared parameters.
pub fn method_arg_types(method: &Method) -> Vec<TypeSig> {
    let mut types = Vec::with_capacity(method.signature.params.len() + 1);
    if method.signature.has_this() {
        let this = match method.declaring_type.upgrade() {
            Some(owner) => {
                let is_value_type = owner.get().is_value_type();
                let owner = TypeDefOrRef::TypeDef(owner);
                if is_value_type {
                    TypeSig::ByRef(Box::new(TypeSig::ValueType(owner)))
                } else {
                    TypeSig::Class(owner)
                }
            }
            None => TypeSig::OBJECT,
        };
        types.push(this);
    }
    types.extend(method.signature.params.iter().cloned());
    types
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

    /// A handler whose end boundary block is dropped ends where the next
    /// surviving block starts, not at the end of the method (which would pull
    /// the code after it into the handler).
    #[test]
    fn dropped_region_end_moves_to_the_next_survivor() {
        let body = Emitter::build(|e| {
            let (try_start, handler_start, dead, after) =
                (e.label(), e.label(), e.label(), e.label());
            e.mark(try_start);
            e.op(OpCode::Nop);
            e.branch(OpCode::Leave, after);
            e.mark(handler_start);
            e.op(OpCode::Pop);
            e.branch(OpCode::Leave, after);
            e.mark(dead);
            e.ldc_i4(1);
            e.op(OpCode::Pop);
            e.branch(OpCode::Br, after);
            e.mark(after);
            e.ret();
            e.exception_handler(None, try_start, handler_start, handler_start, dead);
        });
        let mut blocks = Blocks::from_body(&body);
        assert!(blocks.remove_unreachable());
        let out = blocks.to_body();
        let handler = &out.exception_handlers[0];
        let ret = out
            .instructions
            .iter()
            .position(|i| i.opcode == OpCode::Ret)
            .unwrap();
        assert_eq!(handler.handler_end.0, ret, "the handler ends before `ret`");
    }
}
