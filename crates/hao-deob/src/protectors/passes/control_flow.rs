//! ConfuserEx control-flow unflattening.
//!
//! ConfuserEx replaces a method's straight-line flow with a *switch dispatcher*:
//! a state local is seeded, and a `switch (state)` fans out to fragments, each of
//! which does a step of the real work, assigns the next state, and jumps back to
//! the dispatcher. The real edges are hidden behind that shared local.
//!
//! This pass recovers them for the common (non-predicate) mode, where each
//! fragment assigns the next state as a plain constant. It finds the dispatcher
//! (`ldloc state; switch`), emulates each predecessor ([`crate::engine::emul`]) to learn
//! the constant it leaves in `state`, and rewires that predecessor's edge
//! straight to the real successor `cases[state]`. The dispatcher is thereby
//! orphaned and removed by [`crate::engine::cflow::simplify`]; the leftover state
//! assignments become harmless dead stores.
//!
//! The predicate mode (state mutated by arithmetic from its previous value, or
//! keyed per fragment) leaves `state` unknown to the emulator, so those edges are
//! conservatively left intact — correct, just not yet unflattened.

use crate::prelude::*;

/// Unflattens every recognizable switch dispatcher in `blocks`. Returns whether
/// any edge was rewired.
pub fn unflatten(blocks: &mut Blocks) -> bool {
    let dispatchers = find_dispatchers(blocks);
    let mut changed = false;
    for disp in dispatchers {
        let cases = blocks.blocks[disp].targets.clone();
        // Predecessors as of the start of this dispatcher's pass; rewiring one
        // does not affect another's edge to the same dispatcher.
        let preds = blocks.blocks[disp].sources.clone();
        for p in preds {
            if p == disp {
                continue;
            }
            let Some(k) = dispatch_index(blocks, p, disp) else {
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
fn dispatch_index(blocks: &Blocks, p: BlockId, disp: BlockId) -> Option<usize> {
    let mut e = Emulator::new(0, blocks.locals.len());
    for insn in &blocks.blocks[p].instructions {
        e.emulate(insn);
    }
    let prefix = &blocks.blocks[disp].instructions;
    for insn in &prefix[..prefix.len() - 1] {
        e.emulate(insn);
    }
    usize::try_from(e.peek().as_i32()?).ok()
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
