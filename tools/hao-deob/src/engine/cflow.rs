//! Control-flow simplification over the [`blocks`](crate::engine::blocks) graph.
//!
//! The first and most important pass resolves conditional branches whose
//! condition is statically known — the opaque predicates and switch dispatchers
//! obfuscators rely on. It emulates each block ([`crate::engine::emul`]) and, when the
//! branch direction is decided, rewrites the block to jump unconditionally to the
//! surviving successor, discarding the (now dead) condition. A condition over a
//! value nothing here can know is decided too when it is the same for every
//! value (`x | 1`: see `low_bit`). Blocks that this
//! strands become unreachable and are cleaned up by later dead-block removal.

use hao::dotnet::il::{FlowControl, Instruction, OpCode, Operand};

use crate::engine::address_taken::AddressTaken;
use crate::engine::blocks::{Block, BlockId, Blocks, FIXPOINT_ROUND_LIMIT};
use crate::engine::dataflow::{self, State};
use crate::engine::emul::Emulator;
use crate::engine::low_bit;
use crate::engine::value::Value;

/// Runs the control-flow cleanup to a fixpoint: resolve statically-known
/// branches (per-block, then cross-block), then drop the blocks that resolution
/// stranded, repeating while the cross-block step finds something. Returns
/// whether the graph changed.
pub fn simplify(blocks: &mut Blocks) -> bool {
    let mut changed_any = false;
    let mut rounds = 0;
    loop {
        if rounds == FIXPOINT_ROUND_LIMIT {
            blocks.note_round_limit("cflow");
            break;
        }
        rounds += 1;
        let resolved = resolve_branches(blocks);
        // Then the cross-block fold: a branch whose condition is constant on every
        // path *into* its block — invisible to the per-block pass above, which
        // starts each block from an empty stack and unknown locals.
        let folded = fold_constant_branches(blocks);
        let removed = blocks.remove_unreachable();
        changed_any |= resolved || folded || removed;
        // Only a cross-block fold can give another round work: it cuts paths, so
        // more values are constant on the ones left. The per-block step already
        // ran to its own fixpoint before the dataflow analysis, and dropping
        // unreachable blocks changes no state the analysis computed.
        if !folded {
            break;
        }
    }
    changed_any
}

/// Cross-block constant-branch folding: resolves every conditional branch/switch
/// whose selector is provably constant given the values that reach the block on
/// *all* paths, which [`resolve_branches`] (per-block, from scratch) cannot see.
///
/// It runs the [`dataflow`] worklist over the whole method to recover each block's
/// merged entry state, then re-emulates each conditional block *from that state*
/// and, when the branch direction is thereby decided, rewires it to the single
/// surviving successor — exactly as the per-block path does, but with real
/// incoming locals/arguments rather than ⊤.
///
/// Conservative throughout: a selector that merges to [`Value::Unknown`] is left
/// untouched, so a branch is only ever folded when provably correct. The method's
/// argument count is unknown at this layer, so arguments are modeled as ⊤ (an
/// argument-dependent branch simply never folds, which is correct).
pub fn fold_constant_branches(blocks: &mut Blocks) -> bool {
    if !blocks.blocks().iter().any(ends_in_conditional_branch) {
        return false;
    }
    let analysis = dataflow::analyze(blocks, State::entry(0, blocks.locals.len()));
    let address_taken = AddressTaken::of(blocks);
    let mut changed = false;
    for i in blocks.block_ids() {
        // Only fold a reachable block; an unreachable one (⊥ entry state) is left
        // for dead-block removal.
        let Some(entry) = analysis.entry(i) else {
            continue;
        };
        if let Some(surviving) = resolve_block(blocks, i, Some(entry), &address_taken) {
            make_unconditional(blocks, i, surviving);
            changed = true;
        }
    }
    changed
}

/// Resolves every statically-known conditional branch and switch to a single
/// edge, to a fixpoint. Returns whether anything changed.
pub fn resolve_branches(blocks: &mut Blocks) -> bool {
    let mut changed_any = false;
    let mut rounds = 0;
    let address_taken = AddressTaken::of(blocks);
    loop {
        if rounds == FIXPOINT_ROUND_LIMIT {
            blocks.note_round_limit("resolve-branches");
            break;
        }
        rounds += 1;
        let mut changed = false;
        for i in blocks.block_ids() {
            if let Some(surviving) = resolve_block(blocks, i, None, &address_taken) {
                make_unconditional(blocks, i, surviving);
                changed = true;
            }
        }
        if !changed {
            break;
        }
        changed_any = true;
    }
    changed_any
}

/// Whether `block` ends in a conditional branch or a switch.
fn ends_in_conditional_branch(block: &Block) -> bool {
    block
        .instructions
        .last()
        .is_some_and(|last| last.opcode.flow_control() == FlowControl::CondBranch)
}

/// If block `i` ends in a conditional branch/switch whose direction is known,
/// returns the single surviving successor block.
///
/// `entry` is the block's abstract entry state from the cross-block
/// [`dataflow`] analysis; `None` falls back to the per-block view (empty stack,
/// unknown args/locals), so this one routine serves both the per-block
/// [`resolve_branches`] and the cross-block [`fold_constant_branches`].
fn resolve_block(
    blocks: &Blocks,
    i: BlockId,
    entry: Option<&State>,
    address_taken: &AddressTaken,
) -> Option<BlockId> {
    let block = &blocks[i];
    if !ends_in_conditional_branch(block) {
        return None;
    }
    let last = block.instructions.last()?;

    // Emulate everything up to (not including) the branch. Seeded from the block's
    // merged entry state when the cross-block analysis supplies one, else from an
    // empty stack with unknown args/locals; in-block local dataflow is tracked
    // either way.
    let mut e = match entry {
        Some(state) => state.to_emulator(),
        None => Emulator::new(0, blocks.locals.len()),
    };
    let condition = &block.instructions[..block.instructions.len() - 1];
    for insn in condition {
        address_taken.emulate(&mut e, insn);
    }
    let is_nonzero = |e: &Emulator| {
        e.peek()
            .as_bool()
            .or_else(|| low_bit::is_always_nonzero(condition))
    };
    let fall_through = block.fall_through()?;
    let taken = *block.targets().first()?;

    match last.opcode {
        OpCode::Brtrue | OpCode::Brtrue_S => {
            Some(if is_nonzero(&e)? { taken } else { fall_through })
        }
        OpCode::Brfalse | OpCode::Brfalse_S => {
            Some(if is_nonzero(&e)? { fall_through } else { taken })
        }
        OpCode::Switch => {
            let index = e.peek().as_i32()?;
            let index = usize::try_from(index).ok()?;
            Some(block.targets().get(index).copied().unwrap_or(fall_through))
        }
        // Two-operand comparison branches (`beq`/`bge`/…): when both operands are
        // statically known, fold to the taken or not-taken edge. The second
        // operand is on top of the stack, the first below it.
        op => {
            let n = e.stack.len();
            if n < 2 {
                return None;
            }
            let a = &e.stack[n - 2];
            let b = &e.stack[n - 1];
            Some(if compare_branch(op.long_form(), a, b)? {
                taken
            } else {
                fall_through
            })
        }
    }
}

/// Whether a two-operand comparison branch (long form) is taken, given its two
/// known operands `a` (first pushed) and `b` (second pushed). `None` if the
/// opcode is not such a branch or the operands are not comparable as known
/// numbers of a single width.
fn compare_branch(op: OpCode, a: &Value, b: &Value) -> Option<bool> {
    use std::cmp::Ordering;

    // Ordered comparison of two same-width known numbers. `None` for floats that
    // are unordered (a NaN operand); the caller treats that per the `.un` suffix.
    let ordered = |a: &Value, b: &Value| -> Option<Option<Ordering>> {
        Some(match (a, b) {
            (Value::I32(x), Value::I32(y)) => Some(x.cmp(y)),
            (Value::I64(x), Value::I64(y)) => Some(x.cmp(y)),
            (Value::F64(x, _), Value::F64(y, _)) => x.partial_cmp(y),
            _ => return None,
        })
    };
    // Unsigned ordered comparison (for the `.un` integer forms).
    let unsigned = |a: &Value, b: &Value| -> Option<Ordering> {
        Some(match (a, b) {
            (Value::I32(x), Value::I32(y)) => (*x as u32).cmp(&(*y as u32)),
            (Value::I64(x), Value::I64(y)) => (*x as u64).cmp(&(*y as u64)),
            _ => return None,
        })
    };

    Some(match op {
        OpCode::Beq => ordered(a, b)? == Some(Ordering::Equal),
        // `bne.un` is "not equal, or unordered" — true when the ordered compare is
        // anything but definitely equal (a NaN operand makes it unordered -> true).
        OpCode::Bne_Un => ordered(a, b)? != Some(Ordering::Equal),
        OpCode::Bge => matches!(ordered(a, b)?, Some(Ordering::Greater | Ordering::Equal)),
        OpCode::Bgt => ordered(a, b)? == Some(Ordering::Greater),
        OpCode::Ble => matches!(ordered(a, b)?, Some(Ordering::Less | Ordering::Equal)),
        OpCode::Blt => ordered(a, b)? == Some(Ordering::Less),
        // `.un` forms: unsigned for integers; "unordered or <rel>" for floats.
        OpCode::Bge_Un => match (a, b) {
            (Value::F64(_, _), Value::F64(_, _)) => !matches!(ordered(a, b)?, Some(Ordering::Less)),
            _ => matches!(unsigned(a, b)?, Ordering::Greater | Ordering::Equal),
        },
        OpCode::Bgt_Un => match (a, b) {
            (Value::F64(_, _), Value::F64(_, _)) => {
                ordered(a, b)? != Some(Ordering::Less) && ordered(a, b)? != Some(Ordering::Equal)
            }
            _ => unsigned(a, b)? == Ordering::Greater,
        },
        OpCode::Ble_Un => match (a, b) {
            (Value::F64(_, _), Value::F64(_, _)) => {
                !matches!(ordered(a, b)?, Some(Ordering::Greater))
            }
            _ => matches!(unsigned(a, b)?, Ordering::Less | Ordering::Equal),
        },
        OpCode::Blt_Un => match (a, b) {
            (Value::F64(_, _), Value::F64(_, _)) => {
                ordered(a, b)? != Some(Ordering::Greater) && ordered(a, b)? != Some(Ordering::Equal)
            }
            _ => unsigned(a, b)? == Ordering::Less,
        },
        _ => return None,
    })
}

/// Rewrites block `i` to branch unconditionally to `surviving`: drop the
/// condition (replace the branch with `pop`s to keep the stack balanced) and a
/// `br`, and set the edges to the single target.
fn make_unconditional(blocks: &mut Blocks, i: BlockId, surviving: BlockId) {
    let block = blocks.block_mut(i);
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
    blocks.set_fall_through(i, None);
    blocks.set_targets(i, vec![surviving]);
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

        let mut blocks = Blocks::from_body(&body).unwrap();
        assert!(resolve_branches(&mut blocks));

        let entry = &blocks[BlockId(0)];
        assert_eq!(entry.fall_through(), None);
        assert_eq!(entry.targets(), [BlockId(1)]); // the then-block
        assert_eq!(entry.instructions.last().unwrap().opcode, OpCode::Br);
        // the else-block (block 2) is now unreachable
        assert!(blocks.predecessors(BlockId(2)).is_empty());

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
        let mut blocks = Blocks::from_body(&body).unwrap();
        assert_eq!(blocks.len(), 3);
        assert!(simplify(&mut blocks));
        assert_eq!(blocks.len(), 2); // else-block dropped
        assert_eq!(blocks[BlockId(0)].targets(), [BlockId(1)]);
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
        let mut blocks = Blocks::from_body(&body).unwrap();
        assert!(!resolve_branches(&mut blocks));
        assert!(blocks[BlockId(0)].fall_through().is_some());
    }

    #[test]
    fn resolves_two_operand_beq() {
        // ldc 5; ldc 5; beq hit;  <miss>  hit: <taken>
        // 5 == 5, so `beq` is always taken — the entry becomes an unconditional
        // jump to the hit-block and the fall-through (miss) is stranded.
        let body = Emitter::build(|e| {
            let hit = e.label();
            e.ldc_i4(5);
            e.ldc_i4(5);
            e.branch(OpCode::Beq, hit);
            e.ldc_i4(0);
            e.ret();
            e.mark(hit);
            e.ldc_i4(1);
            e.ret();
        });

        let mut blocks = Blocks::from_body(&body).unwrap();
        assert!(resolve_branches(&mut blocks));
        let entry = &blocks[BlockId(0)];
        assert_eq!(entry.fall_through(), None);
        assert_eq!(entry.targets(), [BlockId(2)]); // the hit-block
        assert_eq!(entry.instructions.last().unwrap().opcode, OpCode::Br);
        assert!(blocks.predecessors(BlockId(1)).is_empty()); // miss-block stranded
        assert_valid_il(&blocks.to_body());
    }

    #[test]
    fn resolves_two_operand_blt_not_taken() {
        // ldc 7; ldc 3; blt hit;  7 < 3 is false, so the not-taken (fall-through)
        // edge survives.
        let body = Emitter::build(|e| {
            let hit = e.label();
            e.ldc_i4(7);
            e.ldc_i4(3);
            e.branch(OpCode::Blt, hit);
            e.ldc_i4(0);
            e.ret();
            e.mark(hit);
            e.ldc_i4(1);
            e.ret();
        });
        let mut blocks = Blocks::from_body(&body).unwrap();
        assert!(resolve_branches(&mut blocks));
        let entry = &blocks[BlockId(0)];
        assert_eq!(entry.fall_through(), None);
        assert_eq!(entry.targets(), [BlockId(1)]); // fall-through (not-taken) block
        assert_valid_il(&blocks.to_body());
    }

    #[test]
    fn resolves_two_operand_unsigned() {
        // ldc.i4 -1 (0xFFFFFFFF); ldc 1; bgt.un hit; unsigned -1 > 1 is true.
        let body = Emitter::build(|e| {
            let hit = e.label();
            e.ldc_i4(-1);
            e.ldc_i4(1);
            e.branch(OpCode::Bgt_Un, hit);
            e.ldc_i4(0);
            e.ret();
            e.mark(hit);
            e.ldc_i4(1);
            e.ret();
        });
        let mut blocks = Blocks::from_body(&body).unwrap();
        assert!(resolve_branches(&mut blocks));
        let entry = &blocks[BlockId(0)];
        assert_eq!(entry.targets(), [BlockId(2)]); // the hit-block (unsigned compare)
        assert_valid_il(&blocks.to_body());
    }

    #[test]
    fn leaves_unknown_two_operand_alone() {
        // arg0 vs constant -> not statically known -> untouched.
        let body = Emitter::build(|e| {
            let hit = e.label();
            e.ldarg(0);
            e.ldc_i4(3);
            e.branch(OpCode::Beq, hit);
            e.ldc_i4(0);
            e.ret();
            e.mark(hit);
            e.ldc_i4(1);
            e.ret();
        });
        let mut blocks = Blocks::from_body(&body).unwrap();
        assert!(!resolve_branches(&mut blocks));
        assert!(blocks[BlockId(0)].fall_through().is_some());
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
        let mut blocks = Blocks::from_body(&body).unwrap();
        assert!(resolve_branches(&mut blocks));
        let entry = &blocks[BlockId(0)];
        assert_eq!(entry.targets().len(), 1);
        assert_eq!(entry.fall_through(), None);
        assert_valid_il(&blocks.to_body());
    }

    /// A diamond where both arms store the **same** constant into a flag local,
    /// then a join block branches on that flag. The per-block pass cannot see the
    /// flag (it starts the join from unknown locals), but the cross-block fold
    /// merges `1` on both arms and resolves the join's `brfalse`.
    fn diamond_const_flag(arm_a: i32, arm_b: i32) -> MethodBody {
        Emitter::build(|e| {
            let flag = e.declare_local(TypeSig::INT32);
            let set_b = e.label();
            let join = e.label();
            let taken = e.label();

            // entry: if (arg0) goto set_b; else fall through to set_a
            e.ldarg(0);
            e.branch(OpCode::Brtrue, set_b);
            // set_a: flag = arm_a; goto join
            e.ldc_i4(arm_a);
            e.stloc(flag);
            e.branch(OpCode::Br, join);
            // set_b: flag = arm_b; goto join
            e.mark(set_b);
            e.ldc_i4(arm_b);
            e.stloc(flag);
            e.branch(OpCode::Br, join);
            // join: if (flag == 0) goto taken; else return 100
            e.mark(join);
            e.ldloc(flag);
            e.branch(OpCode::Brfalse, taken);
            e.ldc_i4(100);
            e.ret();
            // taken: return 200
            e.mark(taken);
            e.ldc_i4(200);
            e.ret();
        })
    }

    #[test]
    fn cross_block_fold_resolves_join_branch() {
        // Both arms set flag = 1, so the join's `brfalse` is never taken.
        let body = diamond_const_flag(1, 1);
        let mut blocks = Blocks::from_body(&body).unwrap();

        // The per-block pass alone cannot fold the join branch: from the join's own
        // (unknown-local) view, `flag` is `Unknown`.
        assert!(
            !resolve_branches(&mut blocks.clone()),
            "per-block resolution must leave the flag-dependent join alone"
        );

        // The cross-block fold sees flag == 1 on all paths and resolves it.
        assert!(fold_constant_branches(&mut blocks));
        simplify(&mut blocks);
        let out = blocks.to_body();
        assert_valid_il(&out);
        // The `brfalse` is gone and the never-taken `return 200` is pruned.
        assert!(!out.instructions.iter().any(|i| i.opcode == OpCode::Brfalse));
        assert!(out
            .instructions
            .iter()
            .any(|i| matches!(i.operand, Operand::Int32(100))));
        assert!(!out
            .instructions
            .iter()
            .any(|i| matches!(i.operand, Operand::Int32(200))));
    }

    #[test]
    fn cross_block_fold_leaves_differing_arms_alone() {
        // Arms disagree (1 vs 0), so `flag` merges to `Unknown` at the join and the
        // branch must survive — folding it would change semantics.
        let body = diamond_const_flag(1, 0);
        let mut blocks = Blocks::from_body(&body).unwrap();
        assert!(!fold_constant_branches(&mut blocks));
        let out = blocks.to_body();
        assert!(out.instructions.iter().any(|i| i.opcode == OpCode::Brfalse));
    }
}
