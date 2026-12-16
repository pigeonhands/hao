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
//! height 0 (verified by [`stack_heights`]). Methods with exception handlers or
//! a `switch` instruction, and methods with fewer than three blocks, are left
//! unchanged — these are follow-ups, not correctness gaps.

use crate::blocks::Cfg;
use crate::pipeline::{Context, Protection};
use crate::rng::Random;
use crate::Result;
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

/// How a block hands control to its successor(s).
enum Terminator {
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

    let cfg = Cfg::parse(body);
    let n = cfg.len();
    if n < 3 {
        return None;
    }

    // Only reroute where the evaluation stack is empty at every block boundary.
    let heights = stack_heights(&body.instructions, returns_value);
    for block in cfg.blocks() {
        if heights.get(block.orig_start()).copied().flatten() != Some(0) {
            return None;
        }
    }

    // Classify each block's terminator.
    let blocks = cfg.blocks();
    let mut terms = Vec::with_capacity(n);
    for (i, block) in blocks.iter().enumerate() {
        let last = block.instructions.last()?;
        let term = match last.opcode.flow_control() {
            FlowControl::Return | FlowControl::Throw => Terminator::Leaves,
            FlowControl::Branch => match &last.operand {
                Operand::Target(l) => Terminator::Branch(cfg.block_starting_at(l.0)?),
                _ => return None,
            },
            FlowControl::CondBranch => {
                let target = match &last.operand {
                    Operand::Target(l) => cfg.block_starting_at(l.0)?,
                    _ => return None,
                };
                let fall = i + 1;
                if fall >= n {
                    return None;
                }
                Terminator::Cond {
                    opcode: last.opcode,
                    target,
                    fall,
                }
            }
            _ => {
                let fall = i + 1;
                if fall >= n {
                    return None;
                }
                Terminator::Fall(fall)
            }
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
            Terminator::Leaves => {
                for instr in &block.instructions {
                    e.emit(instr.clone());
                }
            }
            Terminator::Fall(next) => {
                for instr in &block.instructions {
                    e.emit(instr.clone());
                }
                goto(&mut e, *next);
            }
            Terminator::Branch(target) => {
                for instr in &block.instructions[..block.instructions.len() - 1] {
                    e.emit(instr.clone());
                }
                goto(&mut e, *target);
            }
            Terminator::Cond {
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

    let cfg = Cfg::parse(body);
    let blocks = cfg.blocks();
    // The prefix is the blocks strictly before `split`; the block at `split` is a
    // leader (region boundaries are always leaders), so the split is clean.
    let p = blocks.iter().take_while(|b| b.orig_start() < split).count();
    if blocks.get(p).map(|b| b.orig_start()) != Some(split) || p < 3 {
        return None;
    }

    // Stack must be empty at every prefix block boundary (as for full flatten).
    let heights = stack_heights(&body.instructions, returns_value);
    for block in &blocks[..p] {
        if heights.get(block.orig_start()).copied().flatten() != Some(0) {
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
    for (i, block) in blocks[..p].iter().enumerate() {
        let last = block.instructions.last()?;
        let edge = |target: usize| -> Option<usize> { (target <= p).then_some(target) };
        let term = match last.opcode.flow_control() {
            FlowControl::Return | FlowControl::Throw => Terminator::Leaves,
            FlowControl::Branch => match &last.operand {
                Operand::Target(l) => Terminator::Branch(edge(cfg.block_starting_at(l.0)?)?),
                _ => return None,
            },
            FlowControl::CondBranch => {
                let target = match &last.operand {
                    Operand::Target(l) => edge(cfg.block_starting_at(l.0)?)?,
                    _ => return None,
                };
                let fall = edge(i + 1)?;
                Terminator::Cond {
                    opcode: last.opcode,
                    target,
                    fall,
                }
            }
            _ => Terminator::Fall(edge(i + 1)?),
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
            Terminator::Leaves => {
                for instr in &block.instructions {
                    e.emit(instr.clone());
                }
            }
            Terminator::Fall(next) => {
                for instr in &block.instructions {
                    e.emit(instr.clone());
                }
                goto(&mut e, *next);
            }
            Terminator::Branch(target) => {
                for instr in &block.instructions[..block.instructions.len() - 1] {
                    e.emit(instr.clone());
                }
                goto(&mut e, *target);
            }
            Terminator::Cond {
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
/// (via `Cfg::generate`), preserving behaviour. Blocks inside an exception
/// region (and the entry) are pinned so regions stay contiguous; the rest are
/// shuffled among their slots.
fn jumble(body: &MethodBody, rng: &mut Random) -> Option<MethodBody> {
    let cfg = Cfg::parse(body);
    let n = cfg.len();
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
    let pinned: Vec<bool> = cfg
        .blocks()
        .iter()
        .enumerate()
        .map(|(i, b)| i == 0 || pinned_index(b.orig_start()))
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
    Some(cfg.generate(&order))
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

/// The evaluation-stack height on entry to each instruction (`None` if the
/// instruction is unreachable). Mirrors hao's internal max-stack walk, but
/// records every height. Assumes no exception handlers.
fn stack_heights(instructions: &[Instruction], returns_value: bool) -> Vec<Option<i32>> {
    let mut heights: Vec<Option<i32>> = vec![None; instructions.len()];
    let mut work = vec![(0usize, 0i32)];
    while let Some((mut index, mut height)) = work.pop() {
        loop {
            if index >= instructions.len() || heights[index].is_some() {
                break;
            }
            heights[index] = Some(height);
            let instr = &instructions[index];
            let (pop, push) = stack_effect(instr, returns_value);
            height = (height - pop).max(0) + push;
            match instr.opcode.flow_control() {
                FlowControl::Branch => match instr.operand {
                    Operand::Target(t) => {
                        index = t.0;
                        continue;
                    }
                    _ => break,
                },
                FlowControl::CondBranch => match &instr.operand {
                    Operand::Target(t) => work.push((t.0, height)),
                    Operand::Switch(ts) => work.extend(ts.iter().map(|t| (t.0, height))),
                    _ => {}
                },
                FlowControl::Return | FlowControl::Throw => break,
                _ => {}
            }
            index += 1;
        }
    }
    heights
}

/// How many values `instr` pops and pushes (`ret` pops one when
/// `returns_value`). A public-API reimplementation of hao's internal
/// `stack_effect`.
fn stack_effect(instr: &Instruction, returns_value: bool) -> (i32, i32) {
    let behaviour = instr.opcode.stack_behaviour();
    let sig = match &instr.operand {
        Operand::Token(t) => t.method_sig(),
        Operand::Sig(s) => Some(s.clone()),
        _ => None,
    };
    let param_count = |sig: &MethodSig| (sig.params.len() + sig.varargs.len()) as i32;

    let pop = match (behaviour.pop, instr.opcode, &sig) {
        (Some(n), _, _) => n as i32,
        (None, OpCode::Ret, _) => returns_value as i32,
        (None, OpCode::Newobj, Some(s)) => param_count(s),
        (None, OpCode::Calli, Some(s)) => param_count(s) + s.has_this() as i32 + 1,
        (None, _, Some(s)) => param_count(s) + s.has_this() as i32,
        (None, _, None) => 0,
    };
    let push = match (behaviour.push, &sig) {
        (Some(n), _) => n as i32,
        (None, Some(s)) => !s.ret.is_void() as i32,
        (None, None) => 0,
    };
    (pop, push)
}
