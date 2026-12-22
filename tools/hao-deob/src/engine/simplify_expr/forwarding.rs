//! Which locals and arguments a temporary's value may be forwarded through.

use std::collections::{BTreeMap, BTreeSet};

use hao::dotnet::il::{Instruction, SlotAccess};
use hao::dotnet::signature::TypeSig;

use super::normal_form::{Atom, Leaf, Lin};
use crate::engine::blocks::Blocks;

/// The local slot a `stloc` writes, if `insn` is one.
pub(super) fn store_local_of(insn: &Instruction) -> Option<u16> {
    match insn.local_access() {
        Some((SlotAccess::Store, local)) => Some(local),
        _ => None,
    }
}

/// Locals safe to *symbolically forward*: stored exactly once in the whole method,
/// never address-taken (`ldloca`), and as wide as the value stored. Single-def +
/// non-aliased means the slot holds one value for its whole life after that
/// store, and a 32-bit slot holds exactly the `int32` it was given (a `bool`,
/// `char`, 8- or 16-bit local truncates on the store), which together make
/// substituting its value at a later read sound. Def-before-use and
/// block-locality are enforced separately by the forward walk in [`simplify`].
pub(super) fn forwardable_locals(blocks: &Blocks) -> BTreeSet<u16> {
    let mut store_count: BTreeMap<u16, u32> = BTreeMap::new();
    let mut aliased: BTreeSet<u16> = BTreeSet::new();
    for block in blocks.blocks() {
        for insn in &block.instructions {
            match insn.local_access() {
                Some((SlotAccess::Store, local)) => *store_count.entry(local).or_insert(0) += 1,
                Some((SlotAccess::Address, local)) => {
                    aliased.insert(local);
                }
                Some((SlotAccess::Load, _)) | None => {}
            }
        }
    }
    store_count
        .into_iter()
        .filter(|&(t, n)| {
            n == 1
                && !aliased.contains(&t)
                && blocks.locals.get(t as usize).is_some_and(holds_whole_int32)
        })
        .map(|(t, _)| t)
        .collect()
}

/// Whether a slot of type `ty` keeps every bit of an `int32` stored in it.
pub(super) fn holds_whole_int32(ty: &TypeSig) -> bool {
    use hao::dotnet::signature::PrimitiveType as P;
    match ty {
        TypeSig::Primitive(p) => matches!(p, P::I4 | P::U4),
        TypeSig::Modified { ty, .. } => holds_whole_int32(ty),
        _ => false,
    }
}

/// The largest expression a temporary is bound to, in atoms
/// ([`Lin::atom_count`]). Temporaries defined in terms of one another can
/// spell out an expression exponentially larger than the code that computes
/// it; past this size the temporary stays a temporary.
pub(super) const FORWARDED_ATOM_LIMIT: usize = 64;

/// Args whose value is *not* stable across the method — written with `starg` or
/// address-taken with `ldarga`. An `Arg` leaf of such an arg must not be frozen
/// into a forwarded binding.
pub(super) fn unstable_args(blocks: &Blocks) -> BTreeSet<u16> {
    let mut out = BTreeSet::new();
    for block in blocks.blocks() {
        for insn in &block.instructions {
            if let Some((SlotAccess::Store | SlotAccess::Address, arg)) = insn.arg_access() {
                out.insert(arg);
            }
        }
    }
    out
}

/// Whether every leaf in `lin` is stable from the current program point onward, so
/// substituting `lin` for a local at any later read is sound: an arg that is never
/// written (`!unstable_args`), or a forwardable local whose single store has
/// already executed in this block (`frozen`). Forwarded locals are already
/// expanded away by [`lift`], so the only `Local` leaves left are non-forwarded
/// roots, which must be frozen.
pub(super) fn leaves_stable(
    lin: &Lin,
    unstable_args: &BTreeSet<u16>,
    forwardable: &BTreeSet<u16>,
    frozen: &BTreeSet<u16>,
) -> bool {
    lin.terms
        .keys()
        .all(|atom| atom_leaves_stable(atom, unstable_args, forwardable, frozen))
}

pub(super) fn atom_leaves_stable(
    atom: &Atom,
    unstable_args: &BTreeSet<u16>,
    forwardable: &BTreeSet<u16>,
    frozen: &BTreeSet<u16>,
) -> bool {
    match atom {
        Atom::Leaf(Leaf::Arg(a)) => !unstable_args.contains(a),
        Atom::Leaf(Leaf::Local(x)) => forwardable.contains(x) && frozen.contains(x),
        Atom::Bit(_, a, b) | Atom::Mul(a, b) => {
            leaves_stable(a, unstable_args, forwardable, frozen)
                && leaves_stable(b, unstable_args, forwardable, frozen)
        }
    }
}
