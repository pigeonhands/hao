//! Faint-local elimination: demote stores to a local whose value is never
//! *observed*.
//!
//! Control-flow flattening leaves a dispatcher **state register** behind: after
//! the switch is unflattened into direct branches, the register is still written
//! on every path (`num ^= c; …`) but its value never reaches an observable use —
//! it is only ever read to compute its own next value. Plain dead-store
//! elimination ([`cleanup::demote_dead_stores`](crate::engine::cleanup)) cannot
//! remove it: the local *is* loaded (by its own `num ^= c`), and in a loop each
//! store is even kept live across the back-edge by that self-load, so liveness
//! alone never calls it dead.
//!
//! A **faint** variable is the right notion: a local is faint when its value is
//! used only to compute faint variables (transitively itself), never flowing to
//! an *observable sink* — a branch condition, a call/`newobj` argument, a field,
//! array or indirect store, a `starg`, a `ret`, a `throw`, or an address-taking
//! (`ldloca`). We compute it as a reachability over a dependency graph rather than
//! a flow-sensitive liveness, so a self-referential cycle (the loop case) is
//! handled naturally:
//!
//! - a forward symbolic pass per block tags each evaluation-stack slot with the
//!   set of locals its value derives from (through side-effect-free, non-throwing
//!   ops only);
//! - `stloc X` consuming a value derived from `S` records the edge "X is needed ⇒
//!   every local in `S` is needed" — `X`'s stored value matters only if `X` does;
//! - any **sink** consuming a value derived from `S` seeds every local in `S` as
//!   needed;
//! - the needed set is closed over the edges; every stored local **not** needed is
//!   faint, and all its stores are demoted to `pop`.
//!
//! [`cleanup`](crate::engine::cleanup) then deletes each demoted store's orphaned
//! pure producer (`ldloc; ldc; xor; pop`), which erases the self-loads, and
//! [`prune_locals`](crate::engine::locals) finally drops the now-unreferenced
//! local.
//!
//! # Soundness
//!
//! The analysis assumes each block begins with an empty evaluation stack (the
//! normal case for compiler- and obfuscator-emitted IL). If any block consumes
//! more than it produced (a value threaded across a block edge) or leaves the
//! stack non-empty at its end — including a `catch`/`filter` handler entry, which
//! starts with the exception on the stack — the method is left untouched, so a
//! value whose provenance we cannot model never leads to a wrong removal. A
//! **pinned** local is never faint (its store is a GC anchor). Only `stloc` is
//! ever rewritten (to `pop`), and only for a local proven unobserved on every
//! path, so behaviour is preserved.

use std::collections::{BTreeSet, HashMap, HashSet};

use hao::dotnet::il::{Instruction, OpCode, SlotAccess};
use hao::dotnet::signature::TypeSig;

use crate::engine::blocks::Blocks;

/// The set of locals a stack value derives from, through pure ops.
type Sources = BTreeSet<u16>;

/// Demotes every store to a faint local (see [module docs](self)) to `pop`.
/// Returns whether anything changed.
pub fn remove_faint_locals(blocks: &mut Blocks) -> bool {
    let n_locals = blocks.locals.len();
    if n_locals == 0 {
        return false;
    }

    // Seeds (directly needed) and store-value dependency edges, gathered by a
    // per-block symbolic evaluation. `needed` edges: `deps[X]` ⊇ the locals a
    // value stored into `X` derives from.
    let mut needed: HashSet<u16> = HashSet::new();
    let mut deps: HashMap<u16, Sources> = HashMap::new();
    let mut stored: HashSet<u16> = HashSet::new();

    for block in blocks.blocks() {
        let mut stack: Vec<Sources> = Vec::new();
        for insn in &block.instructions {
            if !step(insn, &mut stack, &mut needed, &mut deps, &mut stored) {
                return false; // unmodeled stack shape — bail, change nothing
            }
        }
        if !stack.is_empty() {
            return false; // value left live across the block edge — bail
        }
    }

    // A pinned local is never faint: its store anchors the pointed-at object.
    for (i, ty) in blocks.locals.iter().enumerate() {
        if matches!(ty, TypeSig::Pinned(_)) {
            needed.insert(i as u16);
        }
    }

    // Close the needed set over the dependency edges.
    let mut work: Vec<u16> = needed.iter().copied().collect();
    while let Some(x) = work.pop() {
        if let Some(srcs) = deps.get(&x) {
            for &s in srcs {
                if needed.insert(s) {
                    work.push(s);
                }
            }
        }
    }

    // Faint = stored somewhere but never needed. If none, nothing to do.
    let faint: HashSet<u16> = stored.difference(&needed).copied().collect();
    if faint.is_empty() {
        return false;
    }

    let mut changed = false;
    for id in blocks.block_ids() {
        for insn in &mut blocks.block_mut(id).instructions {
            if let Some((SlotAccess::Store, x)) = insn.local_access() {
                if faint.contains(&x) {
                    *insn = Instruction::simple(OpCode::Pop);
                    changed = true;
                }
            }
        }
    }
    changed
}

/// Applies one instruction's effect to the symbolic `stack`, recording sinks into
/// `needed`, store-value edges into `deps`, and stored locals into `stored`.
/// Returns `false` if the instruction underflows the modeled stack (a value from
/// another block), which aborts the analysis.
fn step(
    insn: &Instruction,
    stack: &mut Vec<Sources>,
    needed: &mut HashSet<u16>,
    deps: &mut HashMap<u16, Sources>,
    stored: &mut HashSet<u16>,
) -> bool {
    match insn.local_access() {
        // Loads of a local: push the singleton {X}.
        Some((SlotAccess::Load, x)) => {
            stack.push(Sources::from([x]));
            return true;
        }
        // Address-of-local escapes: the local is observable from here on.
        Some((SlotAccess::Address, x)) => {
            needed.insert(x);
            stack.push(Sources::new());
            return true;
        }
        // A store of a local: pop its value's sources and record the edge.
        Some((SlotAccess::Store, x)) => {
            let Some(src) = stack.pop() else {
                return false;
            };
            stored.insert(x);
            deps.entry(x).or_default().extend(src);
            return true;
        }
        None => {}
    }

    match insn.opcode {
        // Pure value pushes with no local provenance.
        _ if pushes_without_local_provenance(insn) => {
            stack.push(Sources::new());
            true
        }
        // `dup` copies the top slot's provenance.
        OpCode::Dup => match stack.last().cloned() {
            Some(top) => {
                stack.push(top);
                true
            }
            None => false,
        },
        // `pop` discards a value — not an observation.
        OpCode::Pop => stack.pop().is_some(),
        // Pure unary op: keep the operand's provenance.
        op if pure_operator(op, 1) => !stack.is_empty(),
        // Pure binary op: the result derives from both operands.
        op if pure_operator(op, 2) => {
            let (Some(b), Some(a)) = (stack.pop(), stack.pop()) else {
                return false;
            };
            let mut s = a;
            s.extend(b);
            stack.push(s);
            true
        }
        // `ret` consumes whatever value it returns: every source becomes needed.
        OpCode::Ret => {
            for s in stack.drain(..) {
                needed.extend(s);
            }
            true
        }
        // Every other instruction is a sink: it may observe its operands. Pop its
        // inputs (per the generic stack effect) and seed their sources as needed,
        // then push its results with no tracked provenance.
        _ => {
            let (pop, push) = insn.stack_delta(false);
            for _ in 0..pop.max(0) {
                match stack.pop() {
                    Some(s) => needed.extend(s),
                    None => return false,
                }
            }
            for _ in 0..push.max(0) {
                stack.push(Sources::new());
            }
            true
        }
    }
}

/// A push that carries no local's value: a constant, an argument load or
/// address, `arglist`, and — beyond the [pure](OpCode::is_pure) class — a
/// static field load or address, `ldtoken` and `sizeof`. Those can run a type
/// initializer or throw, so they are not pure, but this analysis only tracks
/// where local values flow and never deletes the push itself, so all that
/// matters here is that none of them observes a local.
fn pushes_without_local_provenance(insn: &Instruction) -> bool {
    insn.opcode.is_constant_load()
        || matches!(
            insn.arg_access(),
            Some((SlotAccess::Load | SlotAccess::Address, _))
        )
        || matches!(
            insn.opcode,
            OpCode::Arglist | OpCode::Ldsfld | OpCode::Ldsflda | OpCode::Ldtoken | OpCode::Sizeof
        )
}

/// Whether `op` is a [pure](OpCode::is_pure) operator taking `operands` stack
/// values and leaving one, whose result derives from its operands (`neg`,
/// `conv.*`, `add`, `xor`, `ceq`, …). Division, remainder and the `.ovf` forms
/// can throw, so they are not pure and count as sinks.
fn pure_operator(op: OpCode, operands: u8) -> bool {
    let effect = op.stack_behaviour();
    op.is_pure() && effect.pop == Some(operands) && effect.push == Some(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use hao::dotnet::il::{Emitter, MethodBody, Operand};
    use hao::prelude::*;

    /// Writes a module containing `body`, which runs the IL writer's
    /// branch/stack/local validation — catching any malformed rewrite.
    fn assert_valid_il(body: &MethodBody) {
        let mut module = Module::new("T", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let holder = module.add_static_class("T", "H").unwrap();
        holder.add_method(
            Method::public_static(
                "M",
                MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]),
            )
            .with_body(body.clone()),
        );
        module.write().expect("rewritten IL must be writable");
    }

    fn stores_to(body: &MethodBody, idx: u16) -> usize {
        body.instructions
            .iter()
            .filter(|i| i.local_access() == Some((SlotAccess::Store, idx)))
            .count()
    }

    #[test]
    fn removes_acyclic_dead_local() {
        // `num` is initialized and xor-updated but never observed; the method just
        // returns its argument. Every store to `num` must be demoted to `pop`.
        let body = Emitter::build(|e| {
            let num = e.declare_local(TypeSig::INT32);
            e.ldc_i4(0x1234);
            e.stloc(num);
            e.ldloc(num);
            e.ldc_i4(2);
            e.op(OpCode::Xor);
            e.stloc(num);
            e.ldarg(0);
            e.ret();
        });
        let mut blocks = Blocks::from_body(&body).unwrap();
        assert!(remove_faint_locals(&mut blocks));
        let out = blocks.to_body();
        assert_eq!(
            stores_to(&out, 0),
            0,
            "both stores to the dead local demoted"
        );
        assert_valid_il(&out);
    }

    #[test]
    fn removes_dead_local_in_loop() {
        // A loop whose body updates both a real accumulator `acc` (returned) and a
        // dead `junk` (only xor-updated). `junk` is kept live across the back-edge
        // by its own load, so plain liveness never calls it dead — but it is faint.
        let body = Emitter::build(|e| {
            let acc = e.declare_local(TypeSig::INT32);
            let junk = e.declare_local(TypeSig::INT32);
            let head = e.label();
            let body_lbl = e.label();
            e.ldc_i4(0);
            e.stloc(acc);
            e.ldc_i4(0);
            e.stloc(junk);
            e.mark(head);
            e.ldloc(acc);
            e.ldc_i4(10);
            e.branch(OpCode::Blt, body_lbl);
            e.ldloc(acc); // exit: return acc
            e.ret();
            e.mark(body_lbl);
            e.ldloc(acc);
            e.ldc_i4(1);
            e.op(OpCode::Add);
            e.stloc(acc);
            e.ldloc(junk);
            e.ldc_i4(3);
            e.op(OpCode::Xor);
            e.stloc(junk);
            e.branch(OpCode::Br, head);
        });
        let mut blocks = Blocks::from_body(&body).unwrap();
        assert!(remove_faint_locals(&mut blocks));
        let out = blocks.to_body();
        assert_eq!(
            stores_to(&out, 1),
            0,
            "both stores to the dead loop local demoted"
        );
        assert!(
            stores_to(&out, 0) >= 1,
            "the real accumulator's stores are kept"
        );
        assert_valid_il(&out);
    }

    #[test]
    fn keeps_observed_local() {
        // `x` is returned, so it is not faint and its store must survive.
        let body = Emitter::build(|e| {
            let x = e.declare_local(TypeSig::INT32);
            e.ldc_i4(7);
            e.stloc(x);
            e.ldloc(x);
            e.ret();
        });
        let mut blocks = Blocks::from_body(&body).unwrap();
        assert!(!remove_faint_locals(&mut blocks));
        assert_eq!(stores_to(&blocks.to_body(), 0), 1);
    }

    #[test]
    fn keeps_local_used_in_branch_condition() {
        // `flag` feeds a branch condition — an observation — so it is not faint.
        let body = Emitter::build(|e| {
            let flag = e.declare_local(TypeSig::INT32);
            let skip = e.label();
            e.ldc_i4(1);
            e.stloc(flag);
            e.ldloc(flag);
            e.branch(OpCode::Brfalse, skip);
            e.ldarg(0);
            e.ret();
            e.mark(skip);
            e.ldc_i4(0);
            e.ret();
        });
        let mut blocks = Blocks::from_body(&body).unwrap();
        assert!(!remove_faint_locals(&mut blocks));
    }

    #[test]
    fn keeps_address_taken_local() {
        // Taking a local's address makes it observable (it could be read through
        // the pointer), so even an otherwise-unread store must survive.
        let body = Emitter::build(|e| {
            let x = e.declare_local(TypeSig::INT32);
            e.ldc_i4(5);
            e.stloc(x);
            e.emit(Instruction::new(OpCode::Ldloca_S, Operand::Local(x)));
            e.op(OpCode::Pop);
            e.ldarg(0);
            e.ret();
        });
        let mut blocks = Blocks::from_body(&body).unwrap();
        assert!(!remove_faint_locals(&mut blocks));
        assert_eq!(stores_to(&blocks.to_body(), 0), 1);
    }
}
