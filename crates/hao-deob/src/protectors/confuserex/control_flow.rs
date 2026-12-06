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

use hao::dotnet::il::{Instruction, OpCode, Operand};

use crate::engine::blocks::{Block, BlockId, Blocks};
use crate::engine::emul::Emulator;

/// Unflattens every recognizable switch dispatcher in `blocks`. Returns whether
/// any edge was rewired.
pub fn unflatten(blocks: &mut Blocks) -> bool {
    let dispatchers = find_dispatchers(blocks);
    let mut changed = false;
    for (disp, state) in dispatchers {
        let cases = blocks.blocks[disp].targets.clone();
        // Predecessors as of the start of this dispatcher's pass; rewiring one
        // does not affect another's edge to the same dispatcher.
        let preds = blocks.blocks[disp].sources.clone();
        for p in preds {
            if p == disp {
                continue;
            }
            let Some(k) = final_state(blocks, p, state) else {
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

/// Every block ending in `ldloc <state>; switch`, with the state local index.
fn find_dispatchers(blocks: &Blocks) -> Vec<(BlockId, u16)> {
    let mut out = Vec::new();
    for (i, b) in blocks.blocks.iter().enumerate() {
        let n = b.instructions.len();
        if n >= 2 && b.instructions[n - 1].opcode == OpCode::Switch {
            if let Some(state) = local_loaded(&b.instructions[n - 2]) {
                out.push((i, state));
            }
        }
    }
    out
}

/// Emulates block `p` and returns the constant left in local `state`, if known
/// and usable as a (non-negative) switch index.
fn final_state(blocks: &Blocks, p: BlockId, state: u16) -> Option<usize> {
    let mut e = Emulator::new(0, blocks.locals.len());
    for insn in &blocks.blocks[p].instructions {
        e.emulate(insn);
    }
    let value = e.local(state as usize).as_i32()?;
    usize::try_from(value).ok()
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

/// The local index an `ldloc`-family instruction loads, if any.
fn local_loaded(insn: &Instruction) -> Option<u16> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::cflow;
    use hao::dotnet::il::{Emitter, OpCode};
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
}
