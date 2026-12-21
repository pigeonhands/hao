//! The control-flow protection: flattens a method's control flow through a
//! central switch dispatcher.
//!
//! Each basic block becomes a `switch` case. A block's natural successor edges
//! are replaced by assignments to a state local followed by a jump back to the
//! dispatcher, and the blocks are emitted in shuffled physical order, so the
//! original structure is no longer apparent.
//!
//! Correctness rests on only rerouting at points where the evaluation stack is
//! empty: a method is flattened only if every basic-block boundary is at stack
//! height 0 (verified by [`MethodBody::stack_heights`]). Methods with exception
//! handlers or a `switch` instruction, and methods with fewer than three blocks,
//! are left unchanged — these are follow-ups, not correctness gaps.

use crate::pipeline::{Context, Protection};
use crate::rng::Random;
use crate::Result;
use hao::dotnet::il::cfg::{BlockGraph, BlockId, Terminator};
use hao::prelude::*;

/// How control flow is obfuscated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
pub enum Mode {
    /// Flatten into a `switch` dispatcher with a **keyed, chained** transition:
    /// each edge updates the state register in place (`state ^= delta`) rather
    /// than overwriting it with the next state's constant. Because the stored
    /// delta depends on both the source and target block, the next state is a
    /// function of the previous one, so a static pass that recognises the
    /// "store a constant next-state" shape cannot read the dispatch off the
    /// operands — it must track the register as an accumulator across the whole
    /// CFG. The default, and the strongest. Same eligibility as
    /// [`Switch`](Self::Switch).
    #[default]
    KeyedSwitch,
    /// Flatten into a `switch` dispatcher that stores each edge's next state as
    /// a plain (xor-masked) constant. Only methods whose block boundaries are
    /// all at stack height 0, with no exception handlers or `switch`
    /// instruction. Simpler than [`KeyedSwitch`](Self::KeyedSwitch), and
    /// trivially round-tripped by a constant-propagating unflattener.
    Switch,
    /// Physically shuffle the basic blocks and reconnect them with explicit
    /// branches (applies more broadly: any handler-free method with >= 3 blocks).
    Jump,
}

/// The control-flow obfuscation protection.
#[derive(Debug, Clone, Default)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct ControlFlow {
    /// Which transform to apply.
    pub mode: Mode,
}

impl ControlFlow {
    /// A control-flow protection with default settings (`Mode::KeyedSwitch`).
    pub fn new() -> Self {
        Self::default()
    }
}

impl Protection for ControlFlow {
    fn name(&self) -> &str {
        "control-flow"
    }

    fn run(&self, cx: &mut Context<'_>) -> Result<()> {
        let mut rng = cx.rng.stream(self.name());
        let mut flattened_count = 0usize;
        for ty in cx.module.all_types() {
            let methods = ty.get().methods.clone();
            for method in methods {
                let flattened = {
                    let md = method.get();
                    match &md.body {
                        Some(body) => {
                            let returns_value = !md.signature.ret.is_void();
                            match self.mode {
                                // For a switch mode, try full flattening first;
                                // for a method with exception handlers (which full
                                // flattening rejects) fall back to flattening the
                                // straight-line prefix before the first region;
                                // and failing that, to Jump, so every method is
                                // still obfuscated somehow.
                                Mode::KeyedSwitch => flatten(body, returns_value, true, &mut rng)
                                    .or_else(|| flatten_prefix(body, returns_value, true, &mut rng))
                                    .or_else(|| jumble(body, &mut rng)),
                                Mode::Switch => flatten(body, returns_value, false, &mut rng)
                                    .or_else(|| {
                                        flatten_prefix(body, returns_value, false, &mut rng)
                                    })
                                    .or_else(|| jumble(body, &mut rng)),
                                Mode::Jump => jumble(body, &mut rng),
                            }
                        }
                        None => None,
                    }
                };
                if let Some(new_body) = flattened {
                    method.get_mut().body = Some(new_body);
                    flattened_count += 1;
                }
            }
        }
        cx.report_count(flattened_count, "methods flattened");
        Ok(())
    }
}

/// A block's exit with its successor edges already resolved to block indices —
/// the shape the dispatcher rewrite needs, read off a [`BlockGraph`] block's
/// [`terminator`](hao::dotnet::il::cfg::Block::terminator),
/// [`targets`](hao::dotnet::il::cfg::Block::targets) and
/// [`fall_through`](hao::dotnet::il::cfg::Block::fall_through).
enum Exit {
    /// `ret` / `throw`: leaves the method (emitted verbatim).
    Leaves,
    /// Falls into block `usize` after its last (non-branch) instruction.
    Fall(usize),
    /// Unconditional branch to block `usize` (the `br` is dropped).
    Branch(usize),
    /// Conditional branch: keep the condition, routing to `target` or `fall`.
    Cond {
        opcode: OpCode,
        target: usize,
        fall: usize,
    },
}

/// Flattens `body`, or returns `None` if it is not a safe/eligible candidate.
///
/// With `keyed`, each edge updates the state register in place (`state ^=
/// delta`, where `delta = enc(from) ^ enc(to)`); since `state == enc(from)` when
/// the source block runs, this leaves `enc(to)` in the register. The stored
/// delta thus depends on the current block, so the dispatch is not readable from
/// a single operand. Without it, each edge overwrites the register with the
/// absolute (masked) next state.
fn flatten(
    body: &MethodBody,
    returns_value: bool,
    keyed: bool,
    rng: &mut Random,
) -> Option<MethodBody> {
    if !body.exception_handlers.is_empty() {
        return None;
    }
    if body.instructions.iter().any(|i| i.opcode == OpCode::Switch) {
        return None;
    }

    let graph = BlockGraph::from_body(body).ok()?;
    let n = graph.len();
    if n < 3 {
        return None;
    }

    // Only reroute where the evaluation stack is empty at every block boundary.
    // A body whose stack is not statically consistent is left unchanged.
    let heights = body.stack_heights(returns_value).ok()?;
    for block in graph.blocks() {
        let start = block.original_range()?.start;
        if heights.get(start).copied().flatten() != Some(0) {
            return None;
        }
    }

    // Classify each block's exit, its successors resolved to block indices.
    let blocks = graph.blocks();
    let mut terms = Vec::with_capacity(n);
    for block in blocks {
        let term = match block.terminator() {
            Terminator::Return | Terminator::Throw | Terminator::Rethrow => Exit::Leaves,
            Terminator::Branch => Exit::Branch(block.targets().first()?.0),
            Terminator::ConditionalBranch => Exit::Cond {
                opcode: block.instructions.last()?.opcode,
                target: block.targets().first()?.0,
                fall: block.fall_through()?.0,
            },
            Terminator::FallThrough => Exit::Fall(block.fall_through()?.0),
            // No exception handlers and no `switch` instruction (both rejected
            // above), so no block ends in `leave`/`switch`/`endfinally`/
            // `endfilter`; `jmp` leaves with no successor the dispatcher can
            // route to. Any of these means the method is not a candidate.
            Terminator::Switch
            | Terminator::Leave
            | Terminator::EndFinally
            | Terminator::EndFilter
            | Terminator::Jmp => return None,
        };
        terms.push(term);
    }

    // Shuffle the physical layout.
    let mut order: Vec<usize> = (0..n).collect();
    rng.shuffle(&mut order);

    // Opaque-predicate key transform: give each block a random distinct switch
    // slot (a permutation, so slot order reveals neither block ids nor physical
    // order) and an xor mask, so the encoded state is `slot ^ mask` and the
    // dispatcher recovers the slot with a single `xor`. When `keyed`, edges
    // reach a block's encoded state by chaining through the register rather than
    // storing it outright (see [`goto_block`]).
    let mut slot_of: Vec<u32> = (0..n as u32).collect();
    rng.shuffle(&mut slot_of);
    let mask = rng.next_u32();
    let encoded = |block: usize| -> i32 { (slot_of[block] ^ mask) as i32 };
    // switch[slot] -> the block assigned that slot.
    let mut block_for_slot = vec![0usize; n];
    for (block, &slot) in slot_of.iter().enumerate() {
        block_for_slot[slot as usize] = block;
    }

    let mut e = Emitter::new();
    // Preserve the original locals (so ldloc/stloc indices still resolve), then
    // add the dispatcher state local.
    for local in &body.locals {
        e.declare_local(local.clone());
    }
    let state = e.declare_local(TypeSig::INT32);

    let dispatch = e.label();
    let block_label: Vec<_> = (0..n).map(|_| e.label()).collect();
    let switch_targets: Vec<_> = block_for_slot.iter().map(|&b| block_label[b]).collect();

    // Entry: state encodes the original entry block, then jump to the dispatcher.
    e.ldc_i4(encoded(0))
        .stloc(state)
        .branch(OpCode::Br, dispatch);

    // Dispatcher: slot = state ^ mask; jump to the block for that slot.
    e.mark(dispatch);
    e.ldloc(state)
        .ldc_i4(mask as i32)
        .op(OpCode::Xor)
        .switch(switch_targets);
    e.branch(OpCode::Br, dispatch); // unreachable for valid state

    for &i in &order {
        e.mark(block_label[i]);
        let block = &blocks[i];
        // `goto` from this block `i`: the keyed delta uses this block's encoding.
        let goto = |e: &mut Emitter, to: usize| {
            goto_block(e, state, keyed, encoded(i), encoded(to), dispatch);
        };
        match &terms[i] {
            Exit::Leaves => {
                for instr in &block.instructions {
                    e.emit(instr.clone());
                }
            }
            Exit::Fall(next) => {
                for instr in &block.instructions {
                    e.emit(instr.clone());
                }
                goto(&mut e, *next);
            }
            Exit::Branch(target) => {
                for instr in &block.instructions[..block.instructions.len() - 1] {
                    e.emit(instr.clone());
                }
                goto(&mut e, *target);
            }
            Exit::Cond {
                opcode,
                target,
                fall,
            } => {
                for instr in &block.instructions[..block.instructions.len() - 1] {
                    e.emit(instr.clone());
                }
                let on_true = e.label();
                e.branch(*opcode, on_true);
                goto(&mut e, *fall); // false path
                e.mark(on_true);
                goto(&mut e, *target); // true path
            }
        }
    }

    let mut new_body = e.finish();
    new_body.init_locals = true;
    Some(new_body)
}

/// Flattens the straight-line **prefix** of a method with exception handlers:
/// the run of basic blocks before the first protected region. The region, and
/// everything after it, is copied through verbatim (its branch targets and
/// handler boundaries shifted by the prefix's new length), so full flattening's
/// "no exception handlers" restriction is sidestepped for the common shape of a
/// method that does straight-line work and only then enters a `try`.
///
/// It is deliberately conservative — it only fires when the region is entered by
/// a single fall-through from the last prefix block, which is emitted physically
/// last so that fall-through is *preserved* (control is never branched into the
/// `try`, which would be invalid IL). Returns `None` whenever the shape isn't
/// one it can prove safe, leaving [`jumble`] as the fallback.
///
/// All handler kinds (catch/filter/finally/fault) are preserved, since the
/// handler table is rebuilt directly rather than through the emitter.
fn flatten_prefix(
    body: &MethodBody,
    returns_value: bool,
    keyed: bool,
    rng: &mut Random,
) -> Option<MethodBody> {
    let handlers = &body.exception_handlers;
    if handlers.is_empty() {
        return None; // `flatten` already covers handler-free methods.
    }

    // The earliest instruction touched by any region (its try/handler/filter).
    let split = handlers
        .iter()
        .flat_map(|h| {
            let mut v = vec![h.try_start.0, h.handler_start.0];
            if let HandlerKind::Filter(f) = h.kind {
                v.push(f.0);
            }
            v
        })
        .min()?;
    let len = body.instructions.len();
    if split == 0 || split >= len {
        return None; // nothing before the first region, or degenerate.
    }

    if body.instructions[..split]
        .iter()
        .any(|i| i.opcode == OpCode::Switch)
    {
        return None;
    }

    let graph = BlockGraph::from_body(body).ok()?;
    let blocks = graph.blocks();
    // The prefix is the blocks strictly before `split`; the block at `split` is a
    // leader (region boundaries are always leaders), so the split is clean.
    let block_start = |block: &hao::dotnet::il::cfg::Block| block.original_range().map(|r| r.start);
    let p = blocks
        .iter()
        .take_while(|b| block_start(b).is_some_and(|start| start < split))
        .count();
    if blocks.get(p).and_then(block_start) != Some(split) || p < 3 {
        return None;
    }

    // Stack must be empty at every prefix block boundary (as for full flatten).
    let heights = body.stack_heights(returns_value).ok()?;
    for block in &blocks[..p] {
        let start = block.original_range()?.start;
        if heights.get(start).copied().flatten() != Some(0) {
            return None;
        }
    }

    // Classify each prefix block's terminator in terms of prefix block indices.
    // The last block (index `p-1`) must fall straight into the region (block `p`);
    // no other prefix edge may leave the prefix.
    // Edges may stay inside the prefix (block index `< p`) or enter the region
    // (block index exactly `p`, the block starting at `split`); the region-entry
    // edge becomes an explicit `br` to the region, which is legal IL — a `try`
    // may be entered by a branch to its first instruction (only branching *into*
    // a handler/filter, or *out* of a region other than via `leave`, is illegal).
    // Any edge reaching further (`> p`, i.e. inside or past the region) is not
    // something this pass reasons about, so bail.
    let mut terms = Vec::with_capacity(p);
    for block in &blocks[..p] {
        // A prefix edge may stay inside the prefix (block index `< p`) or enter
        // the region (block index exactly `p`); anything further is not reasoned
        // about here.
        let edge = |target: usize| -> Option<usize> { (target <= p).then_some(target) };
        let term = match block.terminator() {
            Terminator::Return | Terminator::Throw | Terminator::Rethrow => Exit::Leaves,
            Terminator::Branch => Exit::Branch(edge(block.targets().first()?.0)?),
            Terminator::ConditionalBranch => Exit::Cond {
                opcode: block.instructions.last()?.opcode,
                target: edge(block.targets().first()?.0)?,
                fall: edge(block.fall_through()?.0)?,
            },
            Terminator::FallThrough => Exit::Fall(edge(block.fall_through()?.0)?),
            // A `switch` in the prefix is rejected above; the prefix precedes
            // every region so it holds no `leave`/`endfinally`/`endfilter`; a
            // `jmp` has no in-method successor. None is a flattening candidate.
            Terminator::Switch
            | Terminator::Leave
            | Terminator::EndFinally
            | Terminator::EndFilter
            | Terminator::Jmp => return None,
        };
        terms.push(term);
    }

    // The region (and everything after it) must not branch back into the prefix,
    // or relocating the prefix would break those edges.
    for instr in &body.instructions[split..] {
        let into_prefix = match &instr.operand {
            Operand::Target(l) => l.0 < split,
            Operand::Switch(ts) => ts.iter().any(|l| l.0 < split),
            _ => false,
        };
        if into_prefix {
            return None;
        }
    }

    // Build the flattened prefix. Every block is reached through the dispatcher,
    // so physical order is free; `region` is marked once, immediately before the
    // appended region/suffix, and every edge into the region branches there.
    let mut e = Emitter::new();
    for local in &body.locals {
        e.declare_local(local.clone());
    }
    let state = e.declare_local(TypeSig::INT32);

    let mut slot_of: Vec<u32> = (0..p as u32).collect();
    rng.shuffle(&mut slot_of);
    let mask = rng.next_u32();
    let encoded = |block: usize| -> i32 { (slot_of[block] ^ mask) as i32 };
    let mut block_for_slot = vec![0usize; p];
    for (block, &slot) in slot_of.iter().enumerate() {
        block_for_slot[slot as usize] = block;
    }

    let dispatch = e.label();
    let region = e.label();
    let block_label: Vec<_> = (0..p).map(|_| e.label()).collect();
    let switch_targets: Vec<_> = block_for_slot.iter().map(|&b| block_label[b]).collect();

    e.ldc_i4(encoded(0))
        .stloc(state)
        .branch(OpCode::Br, dispatch);
    e.mark(dispatch);
    e.ldloc(state)
        .ldc_i4(mask as i32)
        .op(OpCode::Xor)
        .switch(switch_targets);
    e.branch(OpCode::Br, dispatch); // unreachable for a valid state

    let mut order: Vec<usize> = (0..p).collect();
    rng.shuffle(&mut order);

    for &i in &order {
        e.mark(block_label[i]);
        let block = &blocks[i];
        // `to == p` is the region: branch straight there; else chain via dispatch.
        let goto = |e: &mut Emitter, to: usize| {
            if to == p {
                e.branch(OpCode::Br, region);
            } else {
                goto_block(e, state, keyed, encoded(i), encoded(to), dispatch);
            }
        };
        match &terms[i] {
            Exit::Leaves => {
                for instr in &block.instructions {
                    e.emit(instr.clone());
                }
            }
            Exit::Fall(next) => {
                for instr in &block.instructions {
                    e.emit(instr.clone());
                }
                goto(&mut e, *next);
            }
            Exit::Branch(target) => {
                for instr in &block.instructions[..block.instructions.len() - 1] {
                    e.emit(instr.clone());
                }
                goto(&mut e, *target);
            }
            Exit::Cond {
                opcode,
                target,
                fall,
            } => {
                for instr in &block.instructions[..block.instructions.len() - 1] {
                    e.emit(instr.clone());
                }
                let on_true = e.label();
                e.branch(*opcode, on_true);
                goto(&mut e, *fall);
                e.mark(on_true);
                goto(&mut e, *target);
            }
        }
    }

    e.mark(region);
    let mut prefix_body = e.finish();
    let suffix_base = prefix_body.instructions.len();
    // Append the region (and the rest) verbatim, shifting every label by the
    // prefix's new length: original index `j >= split` lands at `j - split +
    // suffix_base`.
    let shift = |j: usize| Label(j - split + suffix_base);
    for instr in &body.instructions[split..] {
        let operand = match &instr.operand {
            Operand::Target(l) => Operand::Target(shift(l.0)),
            Operand::Switch(ts) => Operand::Switch(ts.iter().map(|l| shift(l.0)).collect()),
            other => other.clone(),
        };
        prefix_body.instructions.push(Instruction {
            opcode: instr.opcode,
            operand,
        });
    }

    prefix_body.exception_handlers = handlers
        .iter()
        .map(|h| ExceptionHandler {
            kind: match &h.kind {
                HandlerKind::Filter(l) => HandlerKind::Filter(shift(l.0)),
                other => other.clone(),
            },
            try_start: shift(h.try_start.0),
            try_end: shift(h.try_end.0),
            handler_start: shift(h.handler_start.0),
            handler_end: shift(h.handler_end.0),
        })
        .collect();
    prefix_body.init_locals = true;
    Some(prefix_body)
}

/// Shuffles a method's basic blocks and reconnects them with explicit branches
/// (via [`BlockGraph::reorder`] + [`BlockGraph::to_body`]), preserving
/// behaviour. Blocks inside an exception region (and the entry) are pinned so
/// regions stay contiguous; the rest are shuffled among their slots. A layout
/// that would split a region is refused by `reorder`, in which case the method
/// is left unchanged.
fn jumble(body: &MethodBody, rng: &mut Random) -> Option<MethodBody> {
    let mut graph = BlockGraph::from_body(body).ok()?;
    let n = graph.len();
    if n < 3 {
        return None;
    }

    // Blocks covered by any exception region, including the block right after a
    // region (the end boundary points at it): moving it would invert the
    // region's length. Ranges are inclusive of the end so that block is pinned.
    let pinned_index = |idx: usize| -> bool {
        body.exception_handlers.iter().any(|h| {
            let in_try = (h.try_start.0..=h.try_end.0).contains(&idx);
            let in_handler = (h.handler_start.0..=h.handler_end.0).contains(&idx);
            let in_filter =
                matches!(h.kind, HandlerKind::Filter(f) if (f.0..=h.handler_start.0).contains(&idx));
            in_try || in_handler || in_filter
        })
    };
    // Pin the entry and every region block; shuffle only the free blocks.
    let pinned: Vec<bool> = graph
        .blocks()
        .iter()
        .enumerate()
        .map(|(i, b)| i == 0 || b.original_range().is_some_and(|r| pinned_index(r.start)))
        .collect();
    let free: Vec<usize> = (0..n).filter(|&b| !pinned[b]).collect();
    if free.len() < 2 {
        return None; // nothing meaningful to shuffle
    }
    let mut shuffled = free.clone();
    rng.shuffle(&mut shuffled);

    let mut order = vec![0usize; n];
    for b in 0..n {
        if pinned[b] {
            order[b] = b;
        }
    }
    for (slot, &blk) in free.iter().zip(shuffled.iter()) {
        order[*slot] = blk;
    }
    let layout: Vec<BlockId> = order.into_iter().map(BlockId).collect();
    graph.reorder(&layout).ok()?;
    Some(graph.to_body())
}

/// Emits the transition to a block whose encoded state is `to_enc`, from a block
/// whose encoded state is `from_enc`, then `goto dispatch`.
///
/// `keyed` chains through the register (`state ^= from_enc ^ to_enc`, which maps
/// the live `from_enc` to `to_enc`); otherwise it overwrites (`state = to_enc`).
fn goto_block(
    e: &mut Emitter,
    state: u16,
    keyed: bool,
    from_enc: i32,
    to_enc: i32,
    dispatch: EmitLabel,
) {
    if keyed {
        e.ldloc(state)
            .ldc_i4(from_enc ^ to_enc)
            .op(OpCode::Xor)
            .stloc(state)
            .branch(OpCode::Br, dispatch);
    } else {
        e.ldc_i4(to_enc).stloc(state).branch(OpCode::Br, dispatch);
    }
}
