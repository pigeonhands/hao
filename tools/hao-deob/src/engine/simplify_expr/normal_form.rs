//! The normal form: a linear combination of non-linear atoms over the mod-2³²
//! ring, and the identities applied to it.

use std::collections::BTreeMap;

use hao::dotnet::il::OpCode;

/// A stable value source within a window (no store to it can occur inside a
/// window — a store is not liftable and bounds the window).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Leaf {
    Arg(u16),
    Local(u16),
}

/// The commutative bitwise operators that form non-linear atoms.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum BitOp {
    And,
    Or,
    Xor,
}

impl BitOp {
    pub(super) fn opcode(self) -> OpCode {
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
pub(super) enum Atom {
    Leaf(Leaf),
    /// `a <op> b` over two normalized operands (sorted).
    Bit(BitOp, Box<Lin>, Box<Lin>),
    /// `a * b` where neither operand is a bare constant (sorted).
    Mul(Box<Lin>, Box<Lin>),
}

/// A linear combination `constant + Σ terms[atom]·atom` over the mod-2³² ring.
/// This is the normal form; equal expressions have equal `Lin`s.
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Lin {
    pub(super) constant: i32,
    pub(super) terms: BTreeMap<Atom, i32>,
}

impl Lin {
    pub(super) fn constant(c: i32) -> Self {
        Lin {
            constant: c,
            terms: BTreeMap::new(),
        }
    }

    pub(super) fn leaf(leaf: Leaf) -> Self {
        Lin::atom(Atom::Leaf(leaf))
    }

    pub(super) fn atom(atom: Atom) -> Self {
        let mut terms = BTreeMap::new();
        terms.insert(atom, 1);
        Lin { constant: 0, terms }
    }

    /// How many atoms the form holds, nested ones included: its size as an
    /// expression tree.
    pub(super) fn atom_count(&self) -> usize {
        self.terms
            .keys()
            .map(|atom| match atom {
                Atom::Leaf(_) => 1,
                Atom::Bit(_, a, b) | Atom::Mul(a, b) => 1 + a.atom_count() + b.atom_count(),
            })
            .sum()
    }

    /// The constant value if this is a bare constant (no terms).
    pub(super) fn as_const(&self) -> Option<i32> {
        self.terms.is_empty().then_some(self.constant)
    }

    /// Adds `coeff` to `atom`'s coefficient, dropping the term if it reaches 0.
    pub(super) fn add_term(&mut self, atom: Atom, coeff: i32) {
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
    pub(super) fn add(mut self, other: &Lin) -> Lin {
        self.constant = self.constant.wrapping_add(other.constant);
        for (atom, &coeff) in &other.terms {
            self.add_term(atom.clone(), coeff);
        }
        self
    }

    /// `k * self` (scales the constant and every coefficient).
    pub(super) fn scaled(&self, k: i32) -> Lin {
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
    pub(super) fn mul(self, other: Lin) -> Lin {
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
    pub(super) fn bitop(self, op: BitOp, other: Lin) -> Lin {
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
    pub(super) fn bit_with_const(self, op: BitOp, k: i32) -> Option<Lin> {
        match (op, k) {
            (BitOp::Xor, 0) | (BitOp::Or, 0) | (BitOp::And, -1) => Some(self),
            (BitOp::And, 0) => Some(Lin::constant(0)),
            (BitOp::Or, -1) => Some(Lin::constant(-1)),
            _ => None,
        }
    }
}

/// Orders two operands canonically so a commutative node is shape-stable.
pub(super) fn sorted(a: Lin, b: Lin) -> (Lin, Lin) {
    if a <= b {
        (a, b)
    } else {
        (b, a)
    }
}

/// Applies the two-variable MBA identities to `lin` to a fixpoint, and reduces
/// the operands of every atom recursively. Returns the reduced `Lin`.
pub(super) fn reduce(mut lin: Lin) -> Lin {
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

pub(super) fn reduce_atom(atom: Atom) -> Atom {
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
pub(super) fn apply_mba_rules(lin: &mut Lin) -> bool {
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

pub(super) fn bit_atom(op: BitOp, x: &Lin, y: &Lin) -> Atom {
    Atom::Bit(op, Box::new(x.clone()), Box::new(y.clone()))
}

pub(super) fn remove_bit(lin: &mut Lin, op: BitOp, x: &Lin, y: &Lin) {
    lin.terms.remove(&bit_atom(op, x, y));
}
