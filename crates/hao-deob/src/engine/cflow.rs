//! Control-flow simplification over the [`blocks`](crate::engine::blocks) graph.
//!
//! The first and most important pass resolves conditional branches whose
//! condition is statically known — the opaque predicates and switch dispatchers
//! obfuscators rely on. It emulates each block ([`crate::engine::emul`]) and, when the
//! branch direction is decided, rewrites the block to jump unconditionally to the
//! surviving successor, discarding the (now dead) condition. Blocks that this
//! strands become unreachable and are cleaned up by later dead-block removal.

use hao::dotnet::il::{FlowControl, Instruction, OpCode, Operand};

use crate::engine::blocks::{BlockId, Blocks};
use crate::engine::emul::Emulator;

/// Runs the control-flow cleanup to a fixpoint: resolve statically-known
/// branches, then drop the blocks that resolution stranded, repeating until
/// neither changes anything. Returns whether the graph changed.
pub fn simplify(blocks: &mut Blocks) -> bool {
    let mut changed_any = false;
    loop {
        let resolved = resolve_branches(blocks);
        let removed = blocks.remove_unreachable();
        if resolved || removed {
            changed_any = true;
        } else {
            break;
        }
    }
    changed_any
}

/// Resolves every statically-known conditional branch and switch to a single
/// edge, to a fixpoint. Returns whether anything changed.
pub fn resolve_branches(blocks: &mut Blocks) -> bool {
    let mut changed_any = false;
    loop {
        let mut changed = false;
        for i in 0..blocks.blocks.len() {
            if let Some(surviving) = resolve_block(blocks, i) {
                make_unconditional(blocks, i, surviving);
                changed = true;
            }
        }
        if !changed {
            break;
        }
        blocks.recompute_sources();
        changed_any = true;
    }
    changed_any
}

/// If block `i` ends in a conditional branch/switch whose direction is known,
/// returns the single surviving successor block.
fn resolve_block(blocks: &Blocks, i: BlockId) -> Option<BlockId> {
    let block = &blocks.blocks[i];
    let last = block.instructions.last()?;
    if last.opcode.flow_control() != FlowControl::CondBranch {
        return None;
    }

    // Emulate everything up to (not including) the branch, from an empty stack
    // with unknown args; in-block local dataflow is tracked.
    let mut e = Emulator::new(0, blocks.locals.len());
    for insn in &block.instructions[..block.instructions.len() - 1] {
        e.emulate(insn);
    }
    let fall_through = block.fall_through?;

    match last.opcode {
        OpCode::Brtrue | OpCode::Brtrue_S => Some(if e.peek().as_bool()? {
            *block.targets.first()?
        } else {
            fall_through
        }),
        OpCode::Brfalse | OpCode::Brfalse_S => Some(if e.peek().as_bool()? {
            fall_through
        } else {
            *block.targets.first()?
        }),
        OpCode::Switch => {
            let index = e.peek().as_i32()?;
            let index = usize::try_from(index).ok()?;
            Some(block.targets.get(index).copied().unwrap_or(fall_through))
        }
        _ => None,
    }
}

/// Rewrites block `i` to branch unconditionally to `surviving`: drop the
/// condition (replace the branch with `pop`s to keep the stack balanced) and a
/// `br`, and set the edges to the single target.
fn make_unconditional(blocks: &mut Blocks, i: BlockId, surviving: BlockId) {
    let block = &mut blocks.blocks[i];
    let branch = block.instructions.pop().expect("conditional terminator");
    let pops = branch.opcode.stack_behaviour().pop.unwrap_or(0);
    for _ in 0..pops {
        block.instructions.push(Instruction::simple(OpCode::Pop));
    }
    // A `br` whose operand `to_body` fills in from `targets`.
    block.instructions.push(Instruction::new(
        OpCode::Br,
        Operand::Target(hao::dotnet::il::Label(0)),
    ));
    block.fall_through = None;
    block.targets = vec![surviving];
}

#[cfg(test)]
mod tests {
    use super::*;
    use hao::dotnet::il::{Emitter, MethodBody, OpCode};
    use hao::prelude::*;

    /// Asserts a regenerated body is valid IL: writing a module that contains it
    /// runs the IL writer (branch-label resolution + max-stack computation), which
    /// fails on malformed IL — so a silent `to_body()` regression would be caught.
    fn assert_valid_il(body: &MethodBody) {
        let mut module = Module::new("T", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let holder = module.add_static_class("T", "H").unwrap();
        holder.add_method(
            Method::public_static("M", MethodSig::new_static(TypeSig::INT32, vec![]))
                .with_body(body.clone()),
        );
        module
            .write()
            .expect("deobfuscated IL must be writable (valid branches/stack)");
    }

    #[test]
    fn resolves_opaque_predicate() {
        // ldc.i4 1; brfalse skip;  <then>  skip: <else>
        // The condition `1` is always true, so `brfalse` is never taken — the
        // block should become an unconditional jump to the then-block.
        let body = Emitter::build(|e| {
            let skip = e.label();
            e.ldc_i4(1);
            e.branch(OpCode::Brfalse, skip);
            e.ldc_i4(42);
            e.ret();
            e.mark(skip);
            e.ldc_i4(0);
            e.ret();
        });

        let mut blocks = Blocks::from_body(&body);
        assert!(resolve_branches(&mut blocks));

        let entry = &blocks.blocks[0];
        assert_eq!(entry.fall_through, None);
        assert_eq!(entry.targets, vec![1]); // the then-block
        assert_eq!(entry.instructions.last().unwrap().opcode, OpCode::Br);
        // the else-block (block 2) is now unreachable
        assert!(blocks.blocks[2].sources.is_empty());

        assert_valid_il(&blocks.to_body());
    }

    #[test]
    fn simplify_removes_stranded_block() {
        // Same opaque predicate; after full simplify the unreachable else-block
        // is gone and the result is still valid IL.
        let body = Emitter::build(|e| {
            let skip = e.label();
            e.ldc_i4(1);
            e.branch(OpCode::Brfalse, skip);
            e.ldc_i4(42);
            e.ret();
            e.mark(skip);
            e.ldc_i4(0);
            e.ret();
        });
        let mut blocks = Blocks::from_body(&body);
        assert_eq!(blocks.blocks.len(), 3);
        assert!(simplify(&mut blocks));
        assert_eq!(blocks.blocks.len(), 2); // else-block dropped
        assert_eq!(blocks.blocks[0].targets, vec![1]);
        let out = blocks.to_body();
        // the dead `ldc.i4.0; ret` is gone
        assert!(!out
            .instructions
            .iter()
            .any(|i| i.opcode == OpCode::Ldc_I4_0));
    }

    #[test]
    fn leaves_unknown_branch_alone() {
        // arg0 decides the branch -> not statically known -> untouched.
        let body = Emitter::build(|e| {
            let skip = e.label();
            e.ldarg(0);
            e.branch(OpCode::Brfalse, skip);
            e.ldc_i4(42);
            e.ret();
            e.mark(skip);
            e.ldc_i4(0);
            e.ret();
        });
        let mut blocks = Blocks::from_body(&body);
        assert!(!resolve_branches(&mut blocks));
        assert!(blocks.blocks[0].fall_through.is_some());
    }

    #[test]
    fn resolves_switch() {
        // ldc.i4 1; switch(a, b); default; a: ...; b: ...
        // index 1 selects the second case.
        let body = Emitter::build(|e| {
            let a = e.label();
            let b = e.label();
            e.ldc_i4(1);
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
        let mut blocks = Blocks::from_body(&body);
        assert!(resolve_branches(&mut blocks));
        let entry = &blocks.blocks[0];
        assert_eq!(entry.targets.len(), 1);
        assert_eq!(entry.fall_through, None);
        assert_valid_il(&blocks.to_body());
    }
}
