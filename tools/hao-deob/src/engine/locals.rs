//! Local-variable and `nop` pruning over the [`blocks`](crate::engine::blocks)
//! graph — the final cosmetic cleanup, run after the value/control-flow passes
//! reach their fixpoint, just before a method is written back.
//!
//! Once dead stores are demoted and dead blocks removed, a flattened method is
//! typically left with locals nothing references any more (the dispatcher's state
//! register, scratch slots of inlined-away code) and stray `nop`s from the
//! original IL. This pass drops the unreferenced locals, renumbers the survivors
//! so the `ldloc`/`stloc` indices stay dense, and removes the leftover `nop`s.
//!
//! A **pinned** local (`TypeSig::Pinned`, a `fixed`-statement pointer) is always
//! kept: dropping it would unpin the object it guards (see
//! [`cleanup`](crate::engine::cleanup)). In practice a pinned local is referenced
//! by its own store and so is kept regardless, but it is force-kept defensively.

use std::collections::HashSet;

use hao::dotnet::il::{Instruction, OpCode, Operand};
use hao::dotnet::signature::TypeSig;

use crate::engine::blocks::Blocks;

/// Prunes unreferenced locals (renumbering the survivors) and removes residual
/// `nop`s. Returns whether anything changed.
pub fn prune_locals(blocks: &mut Blocks) -> bool {
    let mut changed = remove_nops(blocks);
    changed |= compact_locals(blocks);
    changed
}

/// Drops `nop` instructions from every block. A block left empty (it was only
/// `nop`s) keeps a single `nop`, since the block model requires a non-empty block
/// and re-materializes its fall-through edge on `to_body`.
fn remove_nops(blocks: &mut Blocks) -> bool {
    let mut changed = false;
    for block in &mut blocks.blocks {
        let before = block.instructions.len();
        block.instructions.retain(|i| i.opcode != OpCode::Nop);
        if block.instructions.is_empty() {
            block.instructions.push(Instruction::simple(OpCode::Nop));
        }
        changed |= block.instructions.len() != before;
    }
    changed
}

/// Removes locals no instruction references and renumbers the rest to a dense
/// `0..k`, rewriting every `ldloc`/`stloc`/`ldloca` to the kept slot. Pinned
/// locals are always kept. Returns whether anything changed.
fn compact_locals(blocks: &mut Blocks) -> bool {
    let n = blocks.locals.len();
    // Slots are 16-bit; a body with more (or none) is left alone.
    if n == 0 || n > usize::from(u16::MAX) {
        return false;
    }

    // Locals referenced by any local instruction, plus pinned locals.
    let mut used: HashSet<u16> = HashSet::new();
    for block in &blocks.blocks {
        for insn in &block.instructions {
            if let Some((_, idx)) = local_ref(insn) {
                // A slot past the declared locals: malformed, don't renumber.
                if usize::from(idx) >= n {
                    return false;
                }
                used.insert(idx);
            }
        }
    }
    for (i, ty) in blocks.locals.iter().enumerate() {
        if matches!(ty, TypeSig::Pinned(_)) {
            used.insert(i as u16);
        }
    }

    // Kept slots in ascending order -> their new dense index.
    let kept: Vec<u16> = (0..n as u16).filter(|i| used.contains(i)).collect();
    if kept.len() == n {
        return false; // every local is live and already dense
    }
    let mut new_index = vec![None; n];
    for (new, &old) in kept.iter().enumerate() {
        new_index[old as usize] = Some(new as u16);
    }

    for block in &mut blocks.blocks {
        for insn in &mut block.instructions {
            if let Some((kind, old)) = local_ref(insn) {
                let new = new_index[old as usize].expect("referenced local is kept");
                *insn = rebuild_local(kind, new);
            }
        }
    }
    blocks.locals = kept
        .iter()
        .map(|&old| blocks.locals[old as usize].clone())
        .collect();
    true
}

/// How a local instruction touches its slot.
#[derive(Clone, Copy)]
enum LocalKind {
    Load,
    Store,
    Address,
}

/// The `(kind, index)` of a local-referencing instruction, if it is one.
fn local_ref(insn: &Instruction) -> Option<(LocalKind, u16)> {
    let operand_index = || match insn.operand {
        Operand::Local(i) => Some(i),
        _ => None,
    };
    Some(match insn.opcode {
        OpCode::Ldloc_0 => (LocalKind::Load, 0),
        OpCode::Ldloc_1 => (LocalKind::Load, 1),
        OpCode::Ldloc_2 => (LocalKind::Load, 2),
        OpCode::Ldloc_3 => (LocalKind::Load, 3),
        OpCode::Ldloc | OpCode::Ldloc_S => (LocalKind::Load, operand_index()?),
        OpCode::Stloc_0 => (LocalKind::Store, 0),
        OpCode::Stloc_1 => (LocalKind::Store, 1),
        OpCode::Stloc_2 => (LocalKind::Store, 2),
        OpCode::Stloc_3 => (LocalKind::Store, 3),
        OpCode::Stloc | OpCode::Stloc_S => (LocalKind::Store, operand_index()?),
        OpCode::Ldloca | OpCode::Ldloca_S => (LocalKind::Address, operand_index()?),
        _ => return None,
    })
}

/// A local instruction of `kind` addressing the (renumbered) slot `index`, in its
/// shortest encoding.
fn rebuild_local(kind: LocalKind, index: u16) -> Instruction {
    match kind {
        LocalKind::Load => Instruction::ldloc(index),
        LocalKind::Store => Instruction::stloc(index),
        LocalKind::Address => {
            let op = if index <= u8::MAX as u16 {
                OpCode::Ldloca_S
            } else {
                OpCode::Ldloca
            };
            Instruction::new(op, Operand::Local(index))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hao::dotnet::il::Emitter;
    use hao::prelude::*;

    /// Asserts a regenerated body is valid IL (writing the module runs the IL
    /// writer's branch/stack/local validation).
    fn assert_valid_il(body: &hao::dotnet::il::MethodBody) {
        let mut module = Module::new("T", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let holder = module.add_static_class("T", "H").unwrap();
        holder.add_method(
            Method::public_static("M", MethodSig::new_static(TypeSig::INT32, vec![]))
                .with_body(body.clone()),
        );
        module.write().expect("pruned IL must be writable");
    }

    #[test]
    fn prunes_unused_local_and_renumbers() {
        // locals 0 and 2 are used; local 1 is dead. A `nop` sits in the middle.
        let body = Emitter::build(|e| {
            let a = e.declare_local(TypeSig::INT32);
            let _dead = e.declare_local(TypeSig::INT32);
            let c = e.declare_local(TypeSig::INT32);
            e.ldc_i4(5);
            e.stloc(a);
            e.op(OpCode::Nop);
            e.ldc_i4(6);
            e.stloc(c);
            e.ldloc(a);
            e.ldloc(c);
            e.op(OpCode::Add);
            e.ret();
        });
        let mut blocks = Blocks::from_body(&body);
        assert!(prune_locals(&mut blocks));
        // The dead local is gone; the two survivors remain.
        assert_eq!(blocks.locals.len(), 2);
        let out = blocks.to_body();
        assert!(!out.instructions.iter().any(|i| i.opcode == OpCode::Nop));
        // Local 2 was renumbered into the dense 0..2 range; no slot >= 2 remains.
        assert!(out
            .instructions
            .iter()
            .filter_map(local_ref)
            .all(|(_, i)| i < 2));
        assert_valid_il(&out);
    }

    #[test]
    fn keeps_pinned_local() {
        // A pinned local, stored but never loaded, must survive pruning.
        let body = Emitter::build(|e| {
            let pinned = e.declare_local(TypeSig::Pinned(Box::new(TypeSig::OBJECT)));
            let used = e.declare_local(TypeSig::INT32);
            e.ldnull();
            e.stloc(pinned);
            e.ldc_i4(1);
            e.stloc(used);
            e.ldloc(used);
            e.ret();
        });
        let mut blocks = Blocks::from_body(&body);
        prune_locals(&mut blocks);
        assert!(
            blocks
                .locals
                .iter()
                .any(|t| matches!(t, TypeSig::Pinned(_))),
            "the pinned local must be kept"
        );
    }

    #[test]
    fn no_change_when_all_locals_live() {
        let body = Emitter::build(|e| {
            let a = e.declare_local(TypeSig::INT32);
            e.ldc_i4(7);
            e.stloc(a);
            e.ldloc(a);
            e.ret();
        });
        let mut blocks = Blocks::from_body(&body);
        assert!(!prune_locals(&mut blocks));
    }

    /// A malformed body naming a local slot past the declared ones is left as
    /// it is, not a panic.
    #[test]
    fn out_of_range_local_is_left_alone() {
        let body = Emitter::build(|e| {
            let _dead = e.declare_local(TypeSig::INT32);
            e.ldloc(7);
            e.ret();
        });
        let mut blocks = Blocks::from_body(&body);
        prune_locals(&mut blocks);
        assert_eq!(blocks.locals.len(), 1);
    }
}
