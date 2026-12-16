//! ConfuserEx control-flow unflattening.
//!
//! ConfuserEx replaces a method's straight-line flow with a *switch dispatcher*:
//! a state local is seeded, and a `switch (state)` fans out to fragments, each of
//! which does a step of the real work, assigns the next state, and jumps back to
//! the dispatcher. The real edges are hidden behind that shared local.
//!
//! This pass recovers them. It finds the dispatcher (`ldloc state; switch`, with
//! an optional `xor mask`), then handles two transition shapes:
//!
//! - **Plain / masked constant** (ConfuserEx, hao-obf `Switch`): each fragment
//!   assigns the next state as a (masked) constant, so emulating the predecessor
//!   alone yields the switch index.
//! - **Keyed / chained** (hao-obf's default `KeyedSwitch`): each edge updates the
//!   state register *in place* (`state ^= enc(from) ^ enc(to)`), so the index is
//!   a function of the state the fragment was *entered* with — unknown to a
//!   predecessor-only emulation. A forward constant-propagation worklist tracks
//!   the single `i32` state register from the method entry across every edge
//!   (the state is a compile-time constant at every program point), recovering
//!   the value each fragment is entered with. Seeding the emulator with that
//!   value then resolves the index exactly as the constant case.
//!
//! Either way, the predecessor's edge is rewired straight to the real successor
//! `cases[index]`. The dispatcher is thereby orphaned and removed by
//! [`crate::engine::cflow::simplify`]; the leftover state assignments become
//! harmless dead stores.

use std::collections::{HashMap, HashSet};

use crate::prelude::*;

/// Unflattens every recognizable switch dispatcher in `blocks`. Returns whether
/// any edge was rewired.
pub fn unflatten(blocks: &mut Blocks) -> bool {
    let dispatchers = find_dispatchers(blocks);
    let mut changed = false;
    // One emulator, reused (reset between runs) across every dispatcher and edge
    // of this method rather than freshly allocated per block: on a many-dispatcher
    // method the per-block/per-edge `Emulator::new` was O(D·N) heap churn.
    let mut emu = Emulator::new(0, blocks.locals.len());
    for disp in dispatchers {
        let cases = blocks.blocks[disp].targets.clone();
        // The state register the dispatcher switches on, and its compile-time
        // value on entry to each block (for the keyed transition, whose index
        // depends on the state a fragment was entered with).
        let state_local = dispatcher_state_local(&blocks.blocks[disp]);
        let entry_state = match state_local {
            Some(sl) => propagate_state(blocks, disp, sl, &mut emu),
            None => HashMap::new(),
        };
        // Predecessors as of the start of this dispatcher's pass; rewiring one
        // does not affect another's edge to the same dispatcher.
        let preds = blocks.blocks[disp].sources.clone();
        for p in preds {
            if p == disp {
                continue;
            }
            let seed = entry_state.get(&p).copied();
            let Some(k) = dispatch_index(blocks, p, disp, state_local, seed, &mut emu) else {
                continue;
            };
            if let Some(&target) = cases.get(k) {
                if rewire(&mut blocks.blocks[p], disp, target) {
                    changed = true;
                }
            }
        }
    }
    if changed {
        blocks.recompute_sources();
    }
    changed
}

/// Every block ending in a `switch` (the dispatchers).
fn find_dispatchers(blocks: &Blocks) -> Vec<BlockId> {
    blocks
        .blocks
        .iter()
        .enumerate()
        .filter(|(_, b)| b.instructions.last().map(|i| i.opcode) == Some(OpCode::Switch))
        .map(|(i, _)| i)
        .collect()
}

/// The switch index predecessor `p` routes to: emulates `p` and then the
/// dispatcher's own instructions up to its `switch` (sharing locals), returning
/// the value that would feed the `switch`, if statically known.
///
/// Executing the dispatcher prefix rather than pattern-matching it decodes any
/// state transform for free — ConfuserEx's plain `ldloc; switch`, hao-obf's
/// `ldloc; ldc <mask>; xor; switch`, and even the stack-neutral leftovers (a dead
/// `ldstr; pop`) that constant-folding an encrypted mask leaves behind.
///
/// For the keyed transition (`state ^= delta`), `p`'s update reads the state it
/// was *entered* with; `seed` supplies that compile-time constant (from
/// [`propagate_state`]) so the emulation resolves. An absolute (constant) store
/// needs no seed and ignores it.
fn dispatch_index(
    blocks: &Blocks,
    p: BlockId,
    disp: BlockId,
    state_local: Option<u16>,
    seed: Option<i32>,
    e: &mut Emulator,
) -> Option<usize> {
    reset(e, blocks.locals.len());
    if let (Some(sl), Some(v)) = (state_local, seed) {
        e.set_local(sl as usize, Value::I32(v));
    }
    for insn in &blocks.blocks[p].instructions {
        e.emulate(insn);
    }
    dispatch_selector(blocks, disp, e)
}

/// Clears a reused [`Emulator`] to a clean start — empty model stack, every local
/// back to [`Value::Unknown`] — so one emulator can be reset and reused across a
/// method's dispatchers and edges instead of allocating a fresh one each run.
fn reset(e: &mut Emulator, num_locals: usize) {
    e.clear_stack();
    for i in 0..num_locals {
        e.set_local(i, Value::Unknown);
    }
}

/// Emulates the dispatcher's prefix (everything up to its trailing `switch`) on
/// `e`, returning the switch index it would feed, if statically known.
fn dispatch_selector(blocks: &Blocks, disp: BlockId, e: &mut Emulator) -> Option<usize> {
    let prefix = &blocks.blocks[disp].instructions;
    for insn in &prefix[..prefix.len() - 1] {
        e.emulate(insn);
    }
    usize::try_from(e.peek().as_i32()?).ok()
}

/// The local the dispatcher switches on: the first `ldloc` in its block (for the
/// recognized shapes the state register is loaded first — `ldloc state; [ldc
/// mask; xor;] switch`). `None` if the dispatcher loads no local.
fn dispatcher_state_local(disp: &Block) -> Option<u16> {
    disp.instructions.iter().find_map(loaded_local)
}

/// The local index an instruction loads, if it is an `ldloc`.
fn loaded_local(insn: &Instruction) -> Option<u16> {
    match insn.opcode {
        OpCode::Ldloc_0 => Some(0),
        OpCode::Ldloc_1 => Some(1),
        OpCode::Ldloc_2 => Some(2),
        OpCode::Ldloc_3 => Some(3),
        OpCode::Ldloc | OpCode::Ldloc_S => match insn.operand {
            Operand::Local(i) => Some(i),
            _ => None,
        },
        _ => None,
    }
}

/// Forward constant-propagation of the dispatcher's state register across the
/// block graph, from the method entry (block 0). Returns the compile-time state
/// value on entry to each block that is reached with a single constant.
///
/// The dispatcher merges many incoming states, so it is never traversed as an
/// ordinary block: an edge into it is resolved to the *one* switch case the
/// incoming state selects (the dispatcher only reads the state, passing it
/// through). Every other block is emulated with its entry state seeded, yielding
/// the exit state its edges carry on. A block reached with two differing
/// constants is *poisoned* (not a valid flattening) so a later rewire never
/// trusts an ambiguous value.
///
/// Poison is propagated transitively to everything downstream of a poisoned
/// block: a block's body is emulated only on its first visit, so once its entry
/// state is ambiguous every exit state derived from it — and, through the
/// dispatcher, any case such a state could select — is equally untrustworthy.
/// The closure only ever *drops* recoveries (conservative, so safe against an
/// adversarial dispatcher) and is a no-op on well-formed output, which never
/// poisons.
fn propagate_state(
    blocks: &Blocks,
    disp: BlockId,
    state_local: u16,
    e: &mut Emulator,
) -> HashMap<BlockId, i32> {
    let n = blocks.blocks.len();
    let mut state_of: HashMap<BlockId, i32> = HashMap::new();
    let mut poisoned: HashSet<BlockId> = HashSet::new();
    let mut processed: HashSet<BlockId> = HashSet::new();
    // (block, state on entry); the entry's incoming state is unknown (it seeds a
    // constant before reaching the dispatcher).
    let mut work: Vec<(BlockId, Value)> = vec![(0, Value::Unknown)];

    while let Some((b, sv)) = work.pop() {
        if b >= n || b == disp {
            continue;
        }
        // Record the single-valued entry state; a conflicting constant poisons it.
        if let Some(v) = sv.as_i32() {
            match state_of.get(&b) {
                Some(&prev) if prev != v => {
                    poisoned.insert(b);
                }
                Some(_) => {}
                None => {
                    state_of.insert(b, v);
                }
            }
        }
        if !processed.insert(b) {
            continue; // body already walked (loops are finite over blocks)
        }

        reset(e, blocks.locals.len());
        e.set_local(state_local as usize, sv);
        for insn in &blocks.blocks[b].instructions {
            e.emulate(insn);
        }
        let exit = e.local(state_local as usize);

        for succ in successors(&blocks.blocks[b]) {
            if succ == disp {
                // Resolve the dispatcher per incoming state: the case it selects
                // inherits the same (pass-through) state value. The block body is
                // fully emulated above (`exit` already captured), so the shared
                // emulator is free to reset and drive the dispatcher prefix.
                reset(e, blocks.locals.len());
                e.set_local(state_local as usize, exit.clone());
                if let Some(sel) = dispatch_selector(blocks, disp, e) {
                    if let Some(&case) = blocks.blocks[disp].targets.get(sel) {
                        work.push((case, exit.clone()));
                    }
                }
            } else {
                work.push((succ, exit.clone()));
            }
        }
    }

    // Transitively taint everything reachable from a poisoned block. A poisoned
    // state entering the dispatcher could select any case, so expand that edge
    // to every switch target.
    let mut tainted = poisoned;
    let mut stack: Vec<BlockId> = tainted.iter().copied().collect();
    while let Some(b) = stack.pop() {
        if b >= n {
            continue;
        }
        let mut reached: Vec<BlockId> = Vec::new();
        for succ in successors(&blocks.blocks[b]) {
            if succ == disp {
                reached.extend(blocks.blocks[disp].targets.iter().copied());
            } else {
                reached.push(succ);
            }
        }
        for r in reached {
            if tainted.insert(r) {
                stack.push(r);
            }
        }
    }
    for b in tainted {
        state_of.remove(&b);
    }
    state_of
}

/// A block's successors: its fall-through edge, then its explicit targets.
fn successors(block: &Block) -> Vec<BlockId> {
    block
        .fall_through
        .into_iter()
        .chain(block.targets.iter().copied())
        .collect()
}

/// Redirects `block`'s edges from `from` to `to`. Returns whether it changed.
fn rewire(block: &mut Block, from: BlockId, to: BlockId) -> bool {
    let mut changed = false;
    if block.fall_through == Some(from) {
        block.fall_through = Some(to);
        changed = true;
    }
    for t in &mut block.targets {
        if *t == from {
            *t = to;
            changed = true;
        }
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use hao::dotnet::il::Emitter;
    use hao::dotnet::signature::TypeSig;

    /// Builds a flattened body computing `x = 10; x = x + 5; return x;` as a
    /// ConfuserEx-style switch state machine, and returns `(body, x_local)`.
    fn flattened() -> hao::dotnet::il::MethodBody {
        let mut e = Emitter::new();
        let x = e.declare_local(TypeSig::INT32);
        let state = e.declare_local(TypeSig::INT32);

        let dispatch = e.label();
        let l0 = e.label();
        let l1 = e.label();
        let l2 = e.label();

        // state = 0; goto dispatch;
        e.ldc_i4(0);
        e.stloc(state);
        e.branch(OpCode::Br, dispatch);

        // dispatch: switch (state) { 0 => l0, 1 => l1, 2 => l2 }
        e.mark(dispatch);
        e.ldloc(state);
        e.switch(vec![l0, l1, l2]);
        e.branch(OpCode::Br, dispatch); // default back-edge

        // l0: x = 10; state = 1; goto dispatch;
        e.mark(l0);
        e.ldc_i4(10);
        e.stloc(x);
        e.ldc_i4(1);
        e.stloc(state);
        e.branch(OpCode::Br, dispatch);

        // l1: x = x + 5; state = 2; goto dispatch;
        e.mark(l1);
        e.ldloc(x);
        e.ldc_i4(5);
        e.op(OpCode::Add);
        e.stloc(x);
        e.ldc_i4(2);
        e.stloc(state);
        e.branch(OpCode::Br, dispatch);

        // l2: return x;
        e.mark(l2);
        e.ldloc(x);
        e.ret();

        e.finish()
    }

    #[test]
    fn unflattens_switch_dispatcher() {
        let body = flattened();
        assert!(body.instructions.iter().any(|i| i.opcode == OpCode::Switch));

        let mut blocks = Blocks::from_body(&body);
        assert!(unflatten(&mut blocks));
        cflow::simplify(&mut blocks);

        let out = blocks.to_body();
        // The dispatcher (and its switch) is gone...
        assert!(!out.instructions.iter().any(|i| i.opcode == OpCode::Switch));
        // ...and the real work survives: load 10, add 5, return.
        assert!(out
            .instructions
            .iter()
            .any(|i| matches!(i.operand, Operand::Int32(10))));
        assert!(out.instructions.iter().any(|i| i.opcode == OpCode::Add));
        assert!(out.instructions.iter().any(|i| i.opcode == OpCode::Ret));
    }

    /// The same machine as [`flattened`], but hao-obf's masked dispatcher:
    /// `switch (state ^ mask)`, with each next-state stored as `slot ^ mask`.
    fn flattened_masked(mask: i32) -> hao::dotnet::il::MethodBody {
        let mut e = Emitter::new();
        let x = e.declare_local(TypeSig::INT32);
        let state = e.declare_local(TypeSig::INT32);
        let dispatch = e.label();
        let (l0, l1, l2) = (e.label(), e.label(), e.label());

        // state = slot(0) ^ mask == mask; goto dispatch;
        e.ldc_i4(mask);
        e.stloc(state);
        e.branch(OpCode::Br, dispatch);
        // dispatch: switch (state ^ mask) { 0 => l0, 1 => l1, 2 => l2 }
        e.mark(dispatch);
        e.ldloc(state);
        e.ldc_i4(mask);
        e.op(OpCode::Xor);
        e.switch(vec![l0, l1, l2]);
        e.branch(OpCode::Br, dispatch);
        // l0: x = 10; state = 1 ^ mask;
        e.mark(l0);
        e.ldc_i4(10);
        e.stloc(x);
        e.ldc_i4(1 ^ mask);
        e.stloc(state);
        e.branch(OpCode::Br, dispatch);
        // l1: x = x + 5; state = 2 ^ mask;
        e.mark(l1);
        e.ldloc(x);
        e.ldc_i4(5);
        e.op(OpCode::Add);
        e.stloc(x);
        e.ldc_i4(2 ^ mask);
        e.stloc(state);
        e.branch(OpCode::Br, dispatch);
        // l2: return x;
        e.mark(l2);
        e.ldloc(x);
        e.ret();
        e.finish()
    }

    /// The same machine as [`flattened`], but hao-obf's **keyed/chained**
    /// dispatcher: each edge updates the state register in place
    /// (`state ^= enc(from) ^ enc(to)`), so the next state depends on the current
    /// one. A predecessor-only emulation cannot resolve it; the forward
    /// state-propagation must.
    fn flattened_keyed(mask: i32) -> hao::dotnet::il::MethodBody {
        let mut e = Emitter::new();
        let x = e.declare_local(TypeSig::INT32);
        let state = e.declare_local(TypeSig::INT32);
        let dispatch = e.label();
        let (l0, l1, l2) = (e.label(), e.label(), e.label());
        let enc = |b: i32| b ^ mask; // slot = identity permutation, xor-masked

        // entry: state = enc(0); goto dispatch
        e.ldc_i4(enc(0));
        e.stloc(state);
        e.branch(OpCode::Br, dispatch);
        // dispatch: switch (state ^ mask) { 0 => l0, 1 => l1, 2 => l2 }
        e.mark(dispatch);
        e.ldloc(state);
        e.ldc_i4(mask);
        e.op(OpCode::Xor);
        e.switch(vec![l0, l1, l2]);
        e.branch(OpCode::Br, dispatch);
        // l0: x = 10; state ^= enc(0) ^ enc(1);
        e.mark(l0);
        e.ldc_i4(10);
        e.stloc(x);
        e.ldloc(state);
        e.ldc_i4(enc(0) ^ enc(1));
        e.op(OpCode::Xor);
        e.stloc(state);
        e.branch(OpCode::Br, dispatch);
        // l1: x = x + 5; state ^= enc(1) ^ enc(2);
        e.mark(l1);
        e.ldloc(x);
        e.ldc_i4(5);
        e.op(OpCode::Add);
        e.stloc(x);
        e.ldloc(state);
        e.ldc_i4(enc(1) ^ enc(2));
        e.op(OpCode::Xor);
        e.stloc(state);
        e.branch(OpCode::Br, dispatch);
        // l2: return x;
        e.mark(l2);
        e.ldloc(x);
        e.ret();
        e.finish()
    }

    #[test]
    fn unflattens_keyed_switch_dispatcher() {
        let body = flattened_keyed(0x1357_9BDF);
        let mut blocks = Blocks::from_body(&body);
        assert!(unflatten(&mut blocks));
        cflow::simplify(&mut blocks);

        let out = blocks.to_body();
        assert!(!out.instructions.iter().any(|i| i.opcode == OpCode::Switch));
        assert!(out
            .instructions
            .iter()
            .any(|i| matches!(i.operand, Operand::Int32(10))));
        assert!(out.instructions.iter().any(|i| i.opcode == OpCode::Add));
        assert!(out.instructions.iter().any(|i| i.opcode == OpCode::Ret));
    }

    /// An adversarial graph in which a merge block `M` is reached with two
    /// differing state constants (10 and 20) and transforms the state by `+1`,
    /// so its single downstream successor `C` would — under a predecessor-only
    /// view — be recorded with a single value derived from just one incoming
    /// state. `propagate_state` must poison `M` *and* taint `C`, recording
    /// neither, so no later rewire trusts the ambiguous value.
    fn poisoned_merge() -> hao::dotnet::il::MethodBody {
        let mut e = Emitter::new();
        let state = e.declare_local(TypeSig::INT32); // local 0
        let pb = e.label();
        let m = e.label();
        let c = e.label();
        let disp = e.label();

        // block0: if (arg0) goto PB; else fall through to PA
        e.ldarg(0);
        e.branch(OpCode::Brtrue, pb);
        // PA: state = 10; goto M
        e.ldc_i4(10);
        e.stloc(state);
        e.branch(OpCode::Br, m);
        // PB: state = 20; goto M
        e.mark(pb);
        e.ldc_i4(20);
        e.stloc(state);
        e.branch(OpCode::Br, m);
        // M (poisoned merge): state = state + 1; goto C
        e.mark(m);
        e.ldloc(state);
        e.ldc_i4(1);
        e.op(OpCode::Add);
        e.stloc(state);
        e.branch(OpCode::Br, c);
        // C: filler that leaves state untouched; return
        e.mark(c);
        e.ldc_i4(0);
        e.op(OpCode::Pop);
        e.ret();
        // DISP: an unreachable switch block, used only as the `disp` argument.
        e.mark(disp);
        e.ldloc(state);
        e.switch(vec![disp]);
        e.finish()
    }

    #[test]
    fn poison_is_propagated_to_successors() {
        let body = poisoned_merge();
        let blocks = Blocks::from_body(&body);

        // Block ids: 0=entry, 1=PA, 2=PB, 3=M, 4=C, 5=DISP(switch).
        let m = 3;
        let c = 4;
        let disp = 5;
        assert_eq!(
            blocks.blocks[disp].instructions.last().map(|i| i.opcode),
            Some(OpCode::Switch),
            "block {disp} is the switch used as the dispatcher"
        );

        let mut emu = Emulator::new(0, blocks.locals.len());
        let state_of = propagate_state(&blocks, disp, 0, &mut emu);
        // The merge is reached with 10 and 20 -> poisoned.
        assert!(
            !state_of.contains_key(&m),
            "the poisoned merge block must not carry a recovered state"
        );
        // ...and the taint reaches its successor, so `C` is not trusted with the
        // single value a predecessor-only walk would have recorded.
        assert!(
            !state_of.contains_key(&c),
            "poison must propagate to the merge's successor"
        );
    }

    #[test]
    fn unflattens_masked_switch_dispatcher() {
        // hao-obf's `switch (state ^ mask)` form (mask a large per-method constant).
        let body = flattened_masked(0x7654_3210);
        let mut blocks = Blocks::from_body(&body);
        assert!(unflatten(&mut blocks));
        cflow::simplify(&mut blocks);

        let out = blocks.to_body();
        assert!(!out.instructions.iter().any(|i| i.opcode == OpCode::Switch));
        assert!(out
            .instructions
            .iter()
            .any(|i| matches!(i.operand, Operand::Int32(10))));
        assert!(out.instructions.iter().any(|i| i.opcode == OpCode::Add));
        assert!(out.instructions.iter().any(|i| i.opcode == OpCode::Ret));
    }
}
