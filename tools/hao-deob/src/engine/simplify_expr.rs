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
//! method whose signature isn't known ([`Blocks::arg_types`]) — bounds the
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

use std::collections::{BTreeMap, BTreeSet};

use hao::dotnet::il::{Const, Instruction, OpCode};

use hao::dotnet::signature::TypeSig;

use crate::engine::blocks::Blocks;

/// A stable value source within a window (no store to it can occur inside a
/// window — a store is not liftable and bounds the window).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Leaf {
    Arg(u16),
    Local(u16),
}

/// The commutative bitwise operators that form non-linear atoms.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum BitOp {
    And,
    Or,
    Xor,
}

impl BitOp {
    fn opcode(self) -> OpCode {
        match self {
            BitOp::And => OpCode::And,
            BitOp::Or => OpCode::Or,
            BitOp::Xor => OpCode::Xor,
        }
    }
}

/// A non-linear sub-term that appears as a unit in a [`Lin`]. Operands of the
/// commutative nodes are stored sorted so structurally-equal atoms compare equal.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Atom {
    Leaf(Leaf),
    /// `a <op> b` over two normalized operands (sorted).
    Bit(BitOp, Box<Lin>, Box<Lin>),
    /// `a * b` where neither operand is a bare constant (sorted).
    Mul(Box<Lin>, Box<Lin>),
}

/// A linear combination `constant + Σ terms[atom]·atom` over the mod-2³² ring.
/// This is the normal form; equal expressions have equal `Lin`s.
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord)]
struct Lin {
    constant: i32,
    terms: BTreeMap<Atom, i32>,
}

impl Lin {
    fn constant(c: i32) -> Self {
        Lin {
            constant: c,
            terms: BTreeMap::new(),
        }
    }

    fn leaf(leaf: Leaf) -> Self {
        Lin::atom(Atom::Leaf(leaf))
    }

    fn atom(atom: Atom) -> Self {
        let mut terms = BTreeMap::new();
        terms.insert(atom, 1);
        Lin { constant: 0, terms }
    }

    /// The constant value if this is a bare constant (no terms).
    fn as_const(&self) -> Option<i32> {
        self.terms.is_empty().then_some(self.constant)
    }

    /// Adds `coeff` to `atom`'s coefficient, dropping the term if it reaches 0.
    fn add_term(&mut self, atom: Atom, coeff: i32) {
        if coeff == 0 {
            return;
        }
        let e = self.terms.entry(atom).or_insert(0);
        *e = e.wrapping_add(coeff);
        if *e == 0 {
            // Re-borrow to remove; the key is still the atom we inserted.
            let zero: Vec<Atom> = self
                .terms
                .iter()
                .filter(|(_, &c)| c == 0)
                .map(|(a, _)| a.clone())
                .collect();
            for a in zero {
                self.terms.remove(&a);
            }
        }
    }

    /// `self + other` (merges constants and term maps).
    fn add(mut self, other: &Lin) -> Lin {
        self.constant = self.constant.wrapping_add(other.constant);
        for (atom, &coeff) in &other.terms {
            self.add_term(atom.clone(), coeff);
        }
        self
    }

    /// `k * self` (scales the constant and every coefficient).
    fn scaled(&self, k: i32) -> Lin {
        if k == 0 {
            return Lin::constant(0);
        }
        Lin {
            constant: self.constant.wrapping_mul(k),
            terms: self
                .terms
                .iter()
                .map(|(a, &c)| (a.clone(), c.wrapping_mul(k)))
                .collect(),
        }
    }

    /// `self * other`: distributes a bare constant into a scale, else forms an
    /// opaque `Mul` atom over the two normalized operands.
    fn mul(self, other: Lin) -> Lin {
        if let Some(k) = other.as_const() {
            return self.scaled(k);
        }
        if let Some(k) = self.as_const() {
            return other.scaled(k);
        }
        let (a, b) = sorted(self, other);
        Lin::atom(Atom::Mul(Box::new(a), Box::new(b)))
    }

    /// `self <op> other` for a commutative bitwise op, applying the cheap
    /// identities (`x^x=0`, `x&x=x`, `x|x=x`, and the constant 0 / −1 cases)
    /// before forming an atom.
    fn bitop(self, op: BitOp, other: Lin) -> Lin {
        // Both constant: fold directly.
        if let (Some(a), Some(b)) = (self.as_const(), other.as_const()) {
            return Lin::constant(match op {
                BitOp::And => a & b,
                BitOp::Or => a | b,
                BitOp::Xor => a ^ b,
            });
        }
        // One constant: absorbing / identity elements.
        if let Some(k) = other.as_const() {
            if let Some(r) = self.clone().bit_with_const(op, k) {
                return r;
            }
        }
        if let Some(k) = self.as_const() {
            if let Some(r) = other.clone().bit_with_const(op, k) {
                return r;
            }
        }
        // Equal operands.
        if self == other {
            return match op {
                BitOp::And | BitOp::Or => self,
                BitOp::Xor => Lin::constant(0),
            };
        }
        let (a, b) = sorted(self, other);
        Lin::atom(Atom::Bit(op, Box::new(a), Box::new(b)))
    }

    /// `self <op> k` for a constant `k`, when `k` is an identity/absorbing
    /// element; `None` otherwise (fall through to a general atom).
    fn bit_with_const(self, op: BitOp, k: i32) -> Option<Lin> {
        match (op, k) {
            (BitOp::Xor, 0) | (BitOp::Or, 0) | (BitOp::And, -1) => Some(self),
            (BitOp::And, 0) => Some(Lin::constant(0)),
            (BitOp::Or, -1) => Some(Lin::constant(-1)),
            _ => None,
        }
    }
}

/// Orders two operands canonically so a commutative node is shape-stable.
fn sorted(a: Lin, b: Lin) -> (Lin, Lin) {
    if a <= b {
        (a, b)
    } else {
        (b, a)
    }
}

/// Applies the two-variable MBA identities to `lin` to a fixpoint, and reduces
/// the operands of every atom recursively. Returns the reduced `Lin`.
fn reduce(mut lin: Lin) -> Lin {
    // Reduce inside atoms first (operands are themselves linear combinations).
    let reduced: Vec<(Atom, i32)> = lin
        .terms
        .iter()
        .map(|(a, &c)| (reduce_atom(a.clone()), c))
        .collect();
    lin.terms.clear();
    for (atom, coeff) in reduced {
        lin.add_term(atom, coeff);
    }

    // Apply the MBA pair rules until none fires (bounded against pathologies).
    for _ in 0..64 {
        if !apply_mba_rules(&mut lin) {
            break;
        }
    }
    lin
}

fn reduce_atom(atom: Atom) -> Atom {
    match atom {
        Atom::Leaf(_) => atom,
        Atom::Bit(op, a, b) => {
            let (a, b) = sorted(reduce(*a), reduce(*b));
            Atom::Bit(op, Box::new(a), Box::new(b))
        }
        Atom::Mul(a, b) => {
            let (a, b) = sorted(reduce(*a), reduce(*b));
            Atom::Mul(Box::new(a), Box::new(b))
        }
    }
}

/// One pass of the MBA pair rules; returns whether it rewrote anything.
///
/// For each unordered operand pair `{x, y}` it reads the coefficients of
/// `x^y`, `x&y`, `x|y` and applies the first identity that matches, merging the
/// operands' own linear combinations back in when a rule introduces them.
fn apply_mba_rules(lin: &mut Lin) -> bool {
    // Gather, per operand pair, the coefficients of its xor/and/or atoms.
    #[derive(Default)]
    struct Coeffs {
        xor: i32,
        and: i32,
        or: i32,
    }
    let mut groups: BTreeMap<(Lin, Lin), Coeffs> = BTreeMap::new();
    for (atom, &c) in &lin.terms {
        if let Atom::Bit(op, a, b) = atom {
            let key = ((**a).clone(), (**b).clone());
            let slot = groups.entry(key).or_default();
            match op {
                BitOp::Xor => slot.xor = c,
                BitOp::And => slot.and = c,
                BitOp::Or => slot.or = c,
            }
        }
    }

    for ((x, y), c) in groups {
        // (a^b) + 2·(a&b) = a + b
        if c.xor != 0 && c.and == c.xor.wrapping_mul(2) {
            remove_bit(lin, BitOp::Xor, &x, &y);
            remove_bit(lin, BitOp::And, &x, &y);
            *lin = lin.clone().add(&x.scaled(c.xor)).add(&y.scaled(c.xor));
            return true;
        }
        // (a&b) + (a^b) = a | b
        if c.and != 0 && c.xor == c.and {
            remove_bit(lin, BitOp::And, &x, &y);
            remove_bit(lin, BitOp::Xor, &x, &y);
            lin.add_term(bit_atom(BitOp::Or, &x, &y), c.and);
            return true;
        }
        // (a|b) − (a^b) = a & b
        if c.or != 0 && c.xor == c.or.wrapping_neg() {
            remove_bit(lin, BitOp::Or, &x, &y);
            remove_bit(lin, BitOp::Xor, &x, &y);
            lin.add_term(bit_atom(BitOp::And, &x, &y), c.or);
            return true;
        }
        // (a|b) − (a&b) = a ^ b
        if c.or != 0 && c.and == c.or.wrapping_neg() {
            remove_bit(lin, BitOp::Or, &x, &y);
            remove_bit(lin, BitOp::And, &x, &y);
            lin.add_term(bit_atom(BitOp::Xor, &x, &y), c.or);
            return true;
        }
        // (a&b) + (a|b) = a + b — holds for all integers; moves the pair of bit
        // atoms back into linear leaf terms. This re-coalesces the residue an
        // interleaved expansion of `a + b` leaves (e.g. `2a + 2b − (a&b) − (a|b)`).
        if c.and != 0 && c.or == c.and {
            remove_bit(lin, BitOp::And, &x, &y);
            remove_bit(lin, BitOp::Or, &x, &y);
            *lin = lin.clone().add(&x.scaled(c.and)).add(&y.scaled(c.and));
            return true;
        }
    }
    false
}

fn bit_atom(op: BitOp, x: &Lin, y: &Lin) -> Atom {
    Atom::Bit(op, Box::new(x.clone()), Box::new(y.clone()))
}

fn remove_bit(lin: &mut Lin, op: BitOp, x: &Lin, y: &Lin) {
    lin.terms.remove(&bit_atom(op, x, y));
}

// --- lifting IL -> Lin -------------------------------------------------------

/// The kind of a liftable instruction (anything else bounds a window).
enum Kind {
    Load(Leaf),
    Const(i32),
    Unary(OpCode),
    Binary(OpCode),
}

/// Which leaves hold an `int32`-like value (`int`, `uint`, and the narrower
/// integers, `char` and `bool`, which the evaluation stack widens to `int32`).
/// Only those may be lifted: the normal form is arithmetic mod 2³², which is
/// wrong for a `long` (whose re-emitted `* 2` would multiply it by an
/// `int32`), a native int, or a float (whose sums must not be reordered).
/// An argument of a method whose signature is unknown is not admitted.
struct IntLeaves {
    args: Vec<bool>,
    locals: Vec<bool>,
}

impl IntLeaves {
    fn of(blocks: &Blocks) -> Self {
        Self {
            args: blocks
                .arg_types
                .as_deref()
                .unwrap_or_default()
                .iter()
                .map(is_int32_like)
                .collect(),
            locals: blocks.locals.iter().map(is_int32_like).collect(),
        }
    }

    fn admits(&self, leaf: &Leaf) -> bool {
        let slots = match leaf {
            Leaf::Arg(_) => &self.args,
            Leaf::Local(_) => &self.locals,
        };
        let (Leaf::Arg(i) | Leaf::Local(i)) = leaf;
        slots.get(*i as usize).copied().unwrap_or(false)
    }
}

/// Whether a value of type `ty` is an `int32` on the evaluation stack.
fn is_int32_like(ty: &TypeSig) -> bool {
    use hao::dotnet::signature::PrimitiveType as P;
    match ty {
        TypeSig::Primitive(p) => match p {
            P::Boolean | P::Char | P::I1 | P::U1 | P::I2 | P::U2 | P::I4 | P::U4 => true,
            P::I8 | P::U8 | P::R4 | P::R8 | P::I | P::U => false,
            P::Void | P::String | P::Object | P::TypedByRef => false,
        },
        TypeSig::Modified { ty, .. } => is_int32_like(ty),
        // An enum's underlying type isn't known here; a struct, a reference, a
        // pointer or a generic parameter isn't an int32.
        _ => false,
    }
}

fn classify(insn: &Instruction, leaves: &IntLeaves) -> Option<Kind> {
    use OpCode::*;
    if let Some(leaf) = leaf_of(insn) {
        return leaves.admits(&leaf).then_some(Kind::Load(leaf));
    }
    if let Some(Const::I4(v)) = insn.const_value() {
        return Some(Kind::Const(v));
    }
    match insn.opcode {
        Neg | Not => Some(Kind::Unary(insn.opcode)),
        Add | Sub | Mul | And | Or | Xor => Some(Kind::Binary(insn.opcode)),
        _ => None,
    }
}

fn leaf_of(insn: &Instruction) -> Option<Leaf> {
    use hao::dotnet::il::Operand;
    use OpCode::*;
    Some(match (insn.opcode, &insn.operand) {
        (Ldarg_0, _) => Leaf::Arg(0),
        (Ldarg_1, _) => Leaf::Arg(1),
        (Ldarg_2, _) => Leaf::Arg(2),
        (Ldarg_3, _) => Leaf::Arg(3),
        (Ldarg | Ldarg_S, Operand::Arg(i)) => Leaf::Arg(*i),
        (Ldloc_0, _) => Leaf::Local(0),
        (Ldloc_1, _) => Leaf::Local(1),
        (Ldloc_2, _) => Leaf::Local(2),
        (Ldloc_3, _) => Leaf::Local(3),
        (Ldloc | Ldloc_S, Operand::Local(i)) => Leaf::Local(*i),
        _ => return None,
    })
}

/// The net stack effect of a liftable kind: `(consumed, produced)`.
fn stack_effect(kind: &Kind) -> (u32, u32) {
    match kind {
        Kind::Load(_) | Kind::Const(_) => (0, 1),
        Kind::Unary(_) => (1, 1),
        Kind::Binary(_) => (2, 1),
    }
}

/// The length of the maximal self-contained pure window starting at `code[0]`:
/// the longest prefix that is entirely liftable, never consumes a value from
/// below the window, and ends holding exactly one value. `0` if none.
fn window_len(code: &[Instruction], leaves: &IntLeaves) -> usize {
    let mut depth: u32 = 0;
    let mut best = 0;
    for (k, insn) in code.iter().enumerate() {
        let Some(kind) = classify(insn, leaves) else {
            break;
        };
        let (consumed, produced) = stack_effect(&kind);
        if depth < consumed {
            break; // would consume a value produced before the window
        }
        depth = depth - consumed + produced;
        if depth == 1 {
            best = k + 1;
        }
    }
    best
}

/// Evaluates a validated single-value window into its normal form, substituting
/// any forwarded local (bound in `env`) with its symbolic value.
fn lift(window: &[Instruction], env: &BTreeMap<u16, Lin>, leaves: &IntLeaves) -> Lin {
    let mut stack: Vec<Lin> = Vec::new();
    for insn in window {
        match classify(insn, leaves).expect("window is all liftable") {
            Kind::Load(Leaf::Local(i)) => {
                stack.push(
                    env.get(&i)
                        .cloned()
                        .unwrap_or_else(|| Lin::leaf(Leaf::Local(i))),
                );
            }
            Kind::Load(leaf) => stack.push(Lin::leaf(leaf)),
            Kind::Const(v) => stack.push(Lin::constant(v)),
            Kind::Unary(op) => {
                let a = stack.pop().expect("unary operand");
                stack.push(match op {
                    OpCode::Neg => a.scaled(-1),
                    OpCode::Not => a.scaled(-1).add(&Lin::constant(-1)), // ~a = -a - 1
                    _ => unreachable!(),
                });
            }
            Kind::Binary(op) => {
                let b = stack.pop().expect("rhs");
                let a = stack.pop().expect("lhs");
                stack.push(match op {
                    OpCode::Add => a.add(&b),
                    OpCode::Sub => a.add(&b.scaled(-1)),
                    OpCode::Mul => a.mul(b),
                    OpCode::And => a.bitop(BitOp::And, b),
                    OpCode::Or => a.bitop(BitOp::Or, b),
                    OpCode::Xor => a.bitop(BitOp::Xor, b),
                    _ => unreachable!(),
                });
            }
        }
    }
    debug_assert_eq!(stack.len(), 1, "window computes exactly one value");
    stack.pop().unwrap_or_default()
}

// --- re-emitting Lin -> IL ---------------------------------------------------

fn emit_lin(lin: &Lin) -> Vec<Instruction> {
    let mut out = Vec::new();

    // Peephole: recover a clean `neg`/`not` for a single negated atom, rather
    // than the linear `-x` / `-x-1` the normalizer folds them into.
    if lin.terms.len() == 1 {
        let (atom, &coeff) = lin.terms.iter().next().unwrap();
        if coeff == -1 && (lin.constant == 0 || lin.constant == -1) {
            emit_atom(&mut out, atom);
            out.push(Instruction::simple(if lin.constant == -1 {
                OpCode::Not
            } else {
                OpCode::Neg
            }));
            return out;
        }
    }

    let mut started = false;
    for (atom, &coeff) in &lin.terms {
        if coeff == 0 {
            continue;
        }
        if !started {
            emit_scaled_atom(&mut out, atom, coeff);
            started = true;
        } else if coeff < 0 && coeff != i32::MIN {
            emit_scaled_atom(&mut out, atom, coeff.wrapping_neg());
            out.push(Instruction::simple(OpCode::Sub));
        } else {
            emit_scaled_atom(&mut out, atom, coeff);
            out.push(Instruction::simple(OpCode::Add));
        }
    }
    if !started {
        out.push(Instruction::ldc_i4(lin.constant));
    } else if lin.constant != 0 {
        out.push(Instruction::ldc_i4(lin.constant));
        out.push(Instruction::simple(OpCode::Add));
    }
    out
}

/// Pushes `k · atom`.
fn emit_scaled_atom(out: &mut Vec<Instruction>, atom: &Atom, k: i32) {
    emit_atom(out, atom);
    match k {
        1 => {}
        -1 => out.push(Instruction::simple(OpCode::Neg)),
        _ => {
            out.push(Instruction::ldc_i4(k));
            out.push(Instruction::simple(OpCode::Mul));
        }
    }
}

fn emit_atom(out: &mut Vec<Instruction>, atom: &Atom) {
    match atom {
        Atom::Leaf(Leaf::Arg(i)) => out.push(Instruction::ldarg(*i)),
        Atom::Leaf(Leaf::Local(i)) => out.push(Instruction::ldloc(*i)),
        Atom::Bit(op, a, b) => {
            out.extend(emit_lin(a));
            out.extend(emit_lin(b));
            out.push(Instruction::simple(op.opcode()));
        }
        Atom::Mul(a, b) => {
            out.extend(emit_lin(a));
            out.extend(emit_lin(b));
            out.push(Instruction::simple(OpCode::Mul));
        }
    }
}

// --- symbolic local forwarding ----------------------------------------------

/// The local slot a `stloc` writes, if `insn` is one.
fn store_local_of(insn: &Instruction) -> Option<u16> {
    use hao::dotnet::il::Operand;
    use OpCode::*;
    Some(match (insn.opcode, &insn.operand) {
        (Stloc_0, _) => 0,
        (Stloc_1, _) => 1,
        (Stloc_2, _) => 2,
        (Stloc_3, _) => 3,
        (Stloc | Stloc_S, Operand::Local(i)) => *i,
        _ => return None,
    })
}

/// Locals safe to *symbolically forward*: stored exactly once in the whole method
/// and never address-taken (`ldloca`). Single-def + non-aliased means the slot
/// holds one value for its whole life after that store, which is what makes
/// substituting its value at a later read sound. Def-before-use and block-locality
/// are enforced separately by the forward walk in [`simplify`].
fn forwardable_locals(blocks: &Blocks) -> BTreeSet<u16> {
    let mut store_count: BTreeMap<u16, u32> = BTreeMap::new();
    let mut aliased: BTreeSet<u16> = BTreeSet::new();
    for block in &blocks.blocks {
        for insn in &block.instructions {
            if let Some(t) = store_local_of(insn) {
                *store_count.entry(t).or_insert(0) += 1;
            }
            if matches!(insn.opcode, OpCode::Ldloca | OpCode::Ldloca_S) {
                if let hao::dotnet::il::Operand::Local(i) = insn.operand {
                    aliased.insert(i);
                }
            }
        }
    }
    store_count
        .into_iter()
        .filter(|&(t, n)| n == 1 && !aliased.contains(&t))
        .map(|(t, _)| t)
        .collect()
}

/// Args whose value is *not* stable across the method — written with `starg` or
/// address-taken with `ldarga`. An `Arg` leaf of such an arg must not be frozen
/// into a forwarded binding.
fn unstable_args(blocks: &Blocks) -> BTreeSet<u16> {
    let mut out = BTreeSet::new();
    for block in &blocks.blocks {
        for insn in &block.instructions {
            if matches!(
                insn.opcode,
                OpCode::Starg | OpCode::Starg_S | OpCode::Ldarga | OpCode::Ldarga_S
            ) {
                if let hao::dotnet::il::Operand::Arg(i) = insn.operand {
                    out.insert(i);
                }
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
fn leaves_stable(
    lin: &Lin,
    unstable_args: &BTreeSet<u16>,
    forwardable: &BTreeSet<u16>,
    frozen: &BTreeSet<u16>,
) -> bool {
    lin.terms
        .keys()
        .all(|atom| atom_leaves_stable(atom, unstable_args, forwardable, frozen))
}

fn atom_leaves_stable(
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

// --- the pass ----------------------------------------------------------------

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
    for block in &mut blocks.blocks {
        let code = &mut block.instructions;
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
            if let Some(t) = code.get(i + len).and_then(store_local_of) {
                if forwardable.contains(&t)
                    && leaves_stable(&lin, &unstable_args, &forwardable, &frozen)
                {
                    env.insert(t, lin.clone());
                }
            }
            let normalized = emit_lin(&lin);
            if normalized != code[i..i + len] {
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

#[cfg(test)]
mod tests {
    use super::*;
    use hao::dotnet::il::Emitter;

    /// A compact, short-form-independent rendering of an instruction.
    fn tok(insn: &Instruction) -> String {
        if let Some(leaf) = leaf_of(insn) {
            return match leaf {
                Leaf::Arg(n) => format!("arg{n}"),
                Leaf::Local(n) => format!("loc{n}"),
            };
        }
        if let Some(Const::I4(v)) = insn.const_value() {
            return format!("c{v}");
        }
        format!("{:?}", insn.opcode)
    }

    /// Builds a straight-line body, normalizes it, and returns the resulting
    /// tokens (minus the trailing `ret`).
    /// Arguments and locals are all `int32`.
    fn simp(build: impl FnOnce(&mut Emitter)) -> Vec<String> {
        let body = Emitter::build(build);
        let mut blocks = Blocks::from_body(&body).with_arg_types(vec![TypeSig::INT32; 4]);
        blocks.locals = vec![TypeSig::INT32; 4];
        simplify(&mut blocks);
        blocks
            .to_body()
            .instructions
            .iter()
            .filter(|i| i.opcode != OpCode::Ret)
            .map(tok)
            .collect()
    }

    #[test]
    fn folds_mba_sum_identity() {
        // (a^b) + 2*(a&b) = a + b
        let out = simp(|e| {
            e.ldarg(0);
            e.ldarg(1);
            e.op(OpCode::Xor);
            e.ldarg(0);
            e.ldarg(1);
            e.op(OpCode::And);
            e.ldc_i4(2);
            e.op(OpCode::Mul);
            e.op(OpCode::Add);
            e.ret();
        });
        assert_eq!(out, ["arg0", "arg1", "Add"]);
    }

    #[test]
    fn folds_or_and_xor_identities() {
        // (a&b) + (a^b) = a | b
        assert_eq!(
            simp(|e| {
                e.ldarg(0);
                e.ldarg(1);
                e.op(OpCode::And);
                e.ldarg(0);
                e.ldarg(1);
                e.op(OpCode::Xor);
                e.op(OpCode::Add);
                e.ret();
            }),
            ["arg0", "arg1", "Or"]
        );
        // (a|b) - (a^b) = a & b
        assert_eq!(
            simp(|e| {
                e.ldarg(0);
                e.ldarg(1);
                e.op(OpCode::Or);
                e.ldarg(0);
                e.ldarg(1);
                e.op(OpCode::Xor);
                e.op(OpCode::Sub);
                e.ret();
            }),
            ["arg0", "arg1", "And"]
        );
        // (a|b) - (a&b) = a ^ b
        assert_eq!(
            simp(|e| {
                e.ldarg(0);
                e.ldarg(1);
                e.op(OpCode::Or);
                e.ldarg(0);
                e.ldarg(1);
                e.op(OpCode::And);
                e.op(OpCode::Sub);
                e.ret();
            }),
            ["arg0", "arg1", "Xor"]
        );
    }

    #[test]
    fn folds_not_into_subtraction() {
        // a + ~b + 1 = a - b
        assert_eq!(
            simp(|e| {
                e.ldarg(0);
                e.ldarg(1);
                e.op(OpCode::Not);
                e.op(OpCode::Add);
                e.ldc_i4(1);
                e.op(OpCode::Add);
                e.ret();
            }),
            ["arg0", "arg1", "Sub"]
        );
    }

    #[test]
    fn cancels_and_collects_like_terms() {
        // x ^ x = 0
        assert_eq!(
            simp(|e| {
                e.ldloc(0);
                e.ldloc(0);
                e.op(OpCode::Xor);
                e.ret();
            }),
            ["c0"]
        );
        // x + x = 2*x
        assert_eq!(
            simp(|e| {
                e.ldloc(0);
                e.ldloc(0);
                e.op(OpCode::Add);
                e.ret();
            }),
            ["loc0", "c2", "Mul"]
        );
    }

    #[test]
    fn canonicalizes_operand_order() {
        // b + a normalizes to the same shape as a + b.
        assert_eq!(
            simp(|e| {
                e.ldarg(1);
                e.ldarg(0);
                e.op(OpCode::Add);
                e.ret();
            }),
            ["arg0", "arg1", "Add"]
        );
    }

    #[test]
    fn folds_all_constant_chain() {
        assert_eq!(
            simp(|e| {
                e.ldc_i4(20);
                e.ldc_i4(22);
                e.op(OpCode::Add);
                e.ret();
            }),
            ["c42"]
        );
    }

    #[test]
    fn forwards_single_def_temps_to_coalesce_interleaved_mba() {
        // Interleaved form of `a + b`: each subterm spilled to a fresh temp, then
        // read back —  t0 = a ^ b;  t1 = a & b;  t0 + 2*t1.
        let out = simp(|e| {
            e.ldarg(0);
            e.ldarg(1);
            e.op(OpCode::Xor);
            e.stloc(0);
            e.ldarg(0);
            e.ldarg(1);
            e.op(OpCode::And);
            e.stloc(1);
            e.ldloc(0);
            e.ldloc(1);
            e.ldc_i4(2);
            e.op(OpCode::Mul);
            e.op(OpCode::Add);
            e.ret();
        });
        // The spill reads are forwarded symbolically and the expression coalesces
        // back to `a + b`. (The now-dead stores are left for cleanup/prune-locals.)
        assert!(
            !out.iter().any(|t| t == "loc0" || t == "loc1"),
            "spill reads forwarded away: {out:?}"
        );
        assert_eq!(
            &out[out.len() - 3..],
            ["arg0", "arg1", "Add"],
            "coalesced tail: {out:?}"
        );
    }

    #[test]
    fn does_not_forward_self_referential_store() {
        // `t0 = t0 + 1` reads t0 *before* its (single) store, so t0 is not frozen
        // when the store is reached — forwarding it would be unsound, so the later
        // read must stay a real `ldloc`.
        let out = simp(|e| {
            e.ldloc(0);
            e.ldc_i4(1);
            e.op(OpCode::Add);
            e.stloc(0);
            e.ldloc(0);
            e.ret();
        });
        assert_eq!(out, ["loc0", "c1", "Add", "Stloc_0", "loc0"], "{out:?}");
    }

    #[test]
    fn keeps_standalone_neg_and_not_clean() {
        // ~x stays ~x (not the linear -x-1), and -x stays neg.
        assert_eq!(
            simp(|e| {
                e.ldarg(0);
                e.op(OpCode::Not);
                e.ret();
            }),
            ["arg0", "Not"]
        );
        assert_eq!(
            simp(|e| {
                e.ldarg(0);
                e.op(OpCode::Neg);
                e.ret();
            }),
            ["arg0", "Neg"]
        );
    }

    /// Only `int32`-like leaves are lifted: a `long`, a float or an argument of
    /// unknown type bounds the window instead.
    #[test]
    fn lifts_only_int32_leaves() {
        let body = Emitter::build(|e| {
            e.ldarg(0);
            e.ldarg(0);
            e.op(OpCode::Add);
            e.ret();
        });
        for arg in [
            TypeSig::INT64,
            TypeSig::FLOAT64,
            TypeSig::Primitive(hao::dotnet::signature::PrimitiveType::I),
        ] {
            let mut blocks = Blocks::from_body(&body).with_arg_types(vec![arg]);
            assert!(!simplify(&mut blocks));
        }
        let mut unknown = Blocks::from_body(&body);
        assert!(!simplify(&mut unknown), "an untyped argument is not lifted");
        let mut int = Blocks::from_body(&body).with_arg_types(vec![TypeSig::INT32]);
        assert!(simplify(&mut int));
    }
}
