//! A generic arithmetic/MBA simplifier: a symbolic normalizer.
//!
//! Where the old fixed reverse-codebook matched hao-obf's exact MBA output shape
//! by shape, this lifts a block's straight-line integer value computation into a
//! canonical symbolic form and re-emits the minimal IL — so it folds *any*
//! algebraically-equivalent expression back, regardless of operand order,
//! nesting, or which obfuscator (if any) produced it. Every rewrite is an
//! identity over the mod-2³² ring, so it is sound on code that merely matches the
//! algebra; it never relies on an obfuscator cooperating.
//!
//! The normal form is a **linear combination** `c + Σ kᵢ·atomᵢ` where each atom
//! is a non-linear sub-term (a leaf `ldarg`/`ldloc`, or a bitwise/`mul` node over
//! recursively-normalized operands). `+`, `-`, `*`-by-constant, unary `neg` and
//! `not` all fold into the coefficients and constant (`~x ≡ -x-1`, `-(−x) ≡ x`),
//! and the known two-variable MBA identities are applied structurally on the
//! normal form:
//!
//! ```text
//!   (a^b) + 2·(a&b)  ->  a + b
//!   (a&b) + (a^b)    ->  a | b
//!   (a|b) − (a^b)    ->  a & b
//!   (a|b) − (a&b)    ->  a ^ b
//!   (a&b) + (a|b)    ->  a + b
//! ```
//!
//! Because the form is canonical these fire no matter how the obfuscator ordered
//! or nested the operands, and the folded `const const op` windows the pass
//! exposes are finished by the [`cleanup`](crate::engine::cleanup) constant
//! folder. Scope: 32-bit integer windows only (`ldc.i4`, `ldarg`/`ldloc` of an
//! `int32`-like argument or local, and `add`/`sub`/`mul`/`and`/`or`/`xor`/`neg`/
//! `not`); any other instruction — `conv`, shifts, `div`/`rem`, `ldc.i8`, loads
//! through a pointer, a call, a `long`/float/native-int leaf, an argument of a
//! method whose signature isn't known ([`Blocks::argument_types`]) — bounds the
//! window, so every lifted value keeps `int32` semantics and no float sum is
//! reordered.
//!
//! **Interleaved / procedural MBA** spills every subterm into a temporary
//! (`t0 = a^b; t1 = a&b; …; t0 + 2·t1`) so that a `stloc`/`ldloc` — neither of
//! which is liftable — bounds every window and the expression never coalesces.
//! [`simplify`] defeats this with *symbolic single-definition forwarding*: a local
//! that is stored exactly once in the method and never address-taken, whose store
//! is fed by a complete liftable window, is bound to that window's normal form;
//! later reads of it substitute the value symbolically, re-coalescing the
//! expression so the `Lin` identities fire. A binding is recorded only when every
//! leaf in it is **stable** from the store onward — an arg never written
//! (`starg`/`ldarga`) or a forwardable local whose store has already executed in
//! the same block — so the rewrite never depends on a particular obfuscator and
//! stays sound against self-reference (`t = t + 1`) or a root reassigned between
//! the store and a read.

mod emit;
mod forwarding;
mod lift;
mod normal_form;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};

use crate::engine::blocks::Blocks;

use emit::emit_lin;
use forwarding::{
    forwardable_locals, leaves_stable, store_local_of, unstable_args, FORWARDED_ATOM_LIMIT,
};
use lift::{lift, window_len, IntLeaves};
use normal_form::{reduce, Lin};

/// Normalizes every straight-line integer expression window in `blocks` to its
/// canonical form and re-emits the minimal IL. Returns whether anything changed.
///
/// Within each block it also forwards single-definition temporaries symbolically
/// (see the module docs), so interleaved/procedural MBA — which spills every
/// subterm to a temp — re-coalesces and folds. Dead stores the forwarding leaves
/// behind are removed by [`cleanup`](crate::engine::cleanup) and
/// [`locals`](crate::engine::locals) in the enclosing block fixpoint.
pub fn simplify(blocks: &mut Blocks) -> bool {
    let forwardable = forwardable_locals(blocks);
    let unstable_args = unstable_args(blocks);
    let leaves = IntLeaves::of(blocks);
    let mut changed = false;
    for id in blocks.block_ids() {
        let code = &mut blocks.block_mut(id).instructions;
        // Per-block forwarding state: `env` maps a slot to its symbolic value,
        // `frozen` is the set of forwardable slots whose store we have passed (so
        // a bare `Local` leaf of one is stable from here on).
        let mut env: BTreeMap<u16, Lin> = BTreeMap::new();
        let mut frozen: BTreeSet<u16> = BTreeSet::new();
        let mut i = 0;
        while i < code.len() {
            let len = window_len(&code[i..], &leaves);
            if len == 0 {
                // A store to a forwardable slot freezes it for later reads.
                if let Some(t) = store_local_of(&code[i]) {
                    if forwardable.contains(&t) {
                        frozen.insert(t);
                    }
                }
                i += 1;
                continue;
            }
            let lin = reduce(lift(&code[i..i + len], &env, &leaves));
            // If this complete window feeds a store to a forwardable slot, bind it
            // — but only when every leaf is stable from here on, so a later
            // substitution is sound.
            let small = lin.atom_count() <= FORWARDED_ATOM_LIMIT;
            if let Some(t) = code.get(i + len).and_then(store_local_of) {
                if small
                    && forwardable.contains(&t)
                    && leaves_stable(&lin, &unstable_args, &forwardable, &frozen)
                {
                    env.insert(t, lin.clone());
                }
            }
            // The window is replaced only by something strictly shorter: a
            // form that is merely different gains nothing, and one that is
            // longer (a forwarded temporary spelled out) undoes itself.
            let normalized = if small { emit_lin(&lin) } else { Vec::new() };
            if small && normalized.len() < len {
                code.splice(i..i + len, normalized.iter().cloned());
                changed = true;
                i += normalized.len(); // the emitted form is already normal
            } else {
                i += len;
            }
        }
    }
    changed
}
