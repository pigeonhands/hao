//! A cross-block symbolic-evaluation framework for the deobfuscation engine.
//!
//! The emulator ([`crate::engine::emul`]) is straight-line only: every pass that
//! uses it builds a fresh [`Emulator`] per block and throws its state away at the
//! block boundary, so no value is ever reasoned about *across* an edge. (The one
//! exception, the bespoke dispatcher-index tracker in
//! [`crate::engine::control_flow`], hand-rolls a single-register forward
//! walk.) This module generalizes that into a reusable dataflow analysis:
//!
//! - a **value lattice** ([`Lattice`]) over the existing [`Value`], with a sound
//!   join ([`Lattice::merge`]) at control-flow merge points;
//! - an **abstract state** ([`State`]) — a model stack plus slot-indexed maps of
//!   argument and local lattice values — threaded across edges;
//! - a **worklist fixpoint** ([`analyze`]) that iterates the block graph until the
//!   per-block entry states stop changing, using the hao-vm [`Emulator`] as the
//!   straight-line transfer function within each block (run from the block's
//!   merged entry state rather than from scratch).
//!
//! It is deliberately *sound but imprecise*: every merge of two differing values
//! collapses to [`Value::Unknown`] (⊤), so a consumer either sees a value that is
//! provably constant on **all** paths into a block or sees `Unknown`. A pass built
//! on this never changes semantics on an `Unknown` — it only ever acts on a
//! definite constant.
//!
//! # Extension point — richer value domains
//!
//! The analysis is parametric over the lattice only through [`Lattice::merge`] and
//! the emulator transfer function; the worklist, the state threading and the
//! join-at-edges logic are value-agnostic. A later precision upgrade — a per-bit
//! "valid mask", or full symbolic expressions — slots in by enriching the
//! value domain and its join *without touching the fixpoint*:
//!
//! - today a slot is concrete-or-`Unknown` ([`Value`]), and two differing
//!   concretes join to `Unknown`;
//! - a masked domain would instead carry `(known_bits, value)` and join by
//!   intersecting the known-bit masks (so `0x0A ⊔ 0x0B` keeps the high nibble
//!   known rather than going fully `Unknown`);
//! - a symbolic domain would carry an expression tree and join to a φ-node.
//!
//! Only [`Lattice`] (its payload and [`Lattice::merge`]) and the emulator's
//! per-instruction semantics would change; [`State::merge`], [`analyze`] and every
//! pass driving them stay as-is. Until then the concrete-or-`Unknown` domain is
//! wholly sufficient for the fully-folded constant chains obfuscators leave behind.

use std::collections::VecDeque;

use hao::dotnet::il::OpCode;

use crate::engine::blocks::{Block, BlockId, Blocks, HandlerEntryStack};
use crate::engine::emul::Emulator;
use crate::engine::value::Value;

/// One cell of the value lattice: the abstract value at a single stack position,
/// argument or local slot.
///
/// The lattice is the flat domain over [`Value`] with a distinguished bottom:
///
/// ```text
///              Reached(Unknown)          ⊤  (reached, not a single known value)
///            /   |     |      \
///   Reached(0) Reached(1) … Reached("hi")   known constants
///            \   |     |      /
///                 Bottom                   ⊥  (program point not yet reached)
/// ```
///
/// [`Value::Unknown`] is the lattice top; any other [`Value`] is a known
/// constant. Merging two *different* constants (or any constant with `Unknown`)
/// yields top — the loss of information that keeps the analysis sound.
#[derive(Clone, Debug, PartialEq, Default)]
pub enum Lattice {
    /// ⊥ — this program point has not been reached on any analyzed path, so there
    /// is no information yet. The identity of [`merge`](Lattice::merge).
    #[default]
    Bottom,
    /// A value reached on some path. [`Value::Unknown`] is ⊤ (reached, but not a
    /// single statically-known value); any other [`Value`] is a known constant.
    Reached(Value),
}

impl Lattice {
    /// ⊥ — the unreached cell.
    pub const fn bottom() -> Self {
        Lattice::Bottom
    }

    /// ⊤ — reached, but not a single known value.
    pub fn top() -> Self {
        Lattice::Reached(Value::Unknown)
    }

    /// A reached cell holding `value` (which may itself be [`Value::Unknown`], i.e.
    /// ⊤).
    pub fn known(value: Value) -> Self {
        Lattice::Reached(value)
    }

    /// Whether this cell is ⊥ (unreached).
    pub fn is_bottom(&self) -> bool {
        matches!(self, Lattice::Bottom)
    }

    /// The concrete [`Value`] a consumer should use for this cell: the known value
    /// if reached, else [`Value::Unknown`] (a ⊥ cell is treated as ⊤ by any
    /// consumer, which is conservative — it never invents a constant).
    pub fn value(&self) -> Value {
        match self {
            Lattice::Bottom => Value::Unknown,
            Lattice::Reached(v) => v.clone(),
        }
    }

    /// The join (least upper bound) of two cells — the value that is sound to
    /// assume when control reaches a point from paths carrying `self` and `other`:
    ///
    /// - `Bottom` is the identity: `⊥ ⊔ x = x`.
    /// - two *equal* known constants survive: `k ⊔ k = k`.
    /// - anything else — two differing constants, or a constant with ⊤ — joins to
    ///   ⊤ (`Reached(Unknown)`).
    ///
    /// Collapsing to ⊤ is always safe: it only ever *loses* the claim that a slot
    /// holds a particular constant, so a consumer that acts only on a definite
    /// constant can never be misled.
    pub fn merge(&self, other: &Self) -> Self {
        match (self, other) {
            (Lattice::Bottom, x) | (x, Lattice::Bottom) => x.clone(),
            (Lattice::Reached(a), Lattice::Reached(b)) => {
                if a == b {
                    Lattice::Reached(a.clone())
                } else {
                    // Differing values (or either already ⊤) -> ⊤. This is the one
                    // place precision is lost; see the module-level extension point
                    // for how a masked/symbolic domain would keep partial info here.
                    Lattice::Reached(Value::Unknown)
                }
            }
        }
    }
}

/// An abstract machine state at a program point: the model evaluation stack plus
/// slot-indexed maps of argument and local lattice values.
///
/// The stack is tracked as a vector of cells; its *height* is part of the state
/// and must stay consistent across a merge (well-formed CIL keeps the stack depth
/// invariant at every reachable point — see [`State::merge`] for the defensive
/// handling of a mismatch). Arguments and locals are dense slot→cell maps (a
/// [`Vec`] indexed by slot is the natural representation, matching the emulator's
/// own layout).
#[derive(Clone, Debug, PartialEq)]
pub struct State {
    /// The model evaluation stack, bottom-of-stack first.
    pub stack: Vec<Lattice>,
    /// Argument slots (the receiver first, for an instance method).
    pub args: Vec<Lattice>,
    /// Local-variable slots.
    pub locals: Vec<Lattice>,
}

impl State {
    /// The entry state of a method: an empty stack with every argument and local
    /// at ⊤ (reached, but not a known value) — the sound assumption that nothing
    /// about the inputs is known on entry.
    pub fn entry(num_args: usize, num_locals: usize) -> Self {
        Self {
            stack: Vec::new(),
            args: vec![Lattice::top(); num_args],
            locals: vec![Lattice::top(); num_locals],
        }
    }

    /// The join of two states: element-wise [`Lattice::merge`] of the stack, the
    /// arguments and the locals.
    ///
    /// The stack and slot vectors are merged over their common length. In
    /// well-formed CIL every reachable point has a single stack depth, so the
    /// lengths always match; a mismatch (malformed or adversarial IL) is handled
    /// defensively by truncating to the shorter — a strict loss of information, so
    /// still sound, and it only ever shrinks, so the fixpoint still terminates.
    pub fn merge(&self, other: &Self) -> Self {
        Self {
            stack: merge_cells(&self.stack, &other.stack),
            args: merge_cells(&self.args, &other.args),
            locals: merge_cells(&self.locals, &other.locals),
        }
    }

    /// Seeds a fresh [`Emulator`] from this state: arguments and locals from the
    /// slot maps, the model stack from the stack cells. Used to run a block's
    /// straight-line transfer function from its merged entry state.
    pub fn to_emulator(&self) -> Emulator {
        let mut e = Emulator::new(self.args.len(), self.locals.len());
        for (i, a) in self.args.iter().enumerate() {
            e.set_arg(i, a.value());
        }
        for (i, l) in self.locals.iter().enumerate() {
            e.set_local(i, l.value());
        }
        for cell in &self.stack {
            e.push(cell.value());
        }
        e
    }

    /// Reads an emulator's stack/args/locals back into an abstract state — the
    /// exit state of a block. A reference to shared mutable storage (an array,
    /// object, native object or a pointer into one) becomes ⊤: the emulator
    /// mutates such storage in place, so a block run later from the same
    /// state would see, and change, what this path stored (see
    /// [`opaque_if_shared`]).
    pub fn from_emulator(e: &Emulator) -> Self {
        let cell = |v: &Value| Lattice::known(opaque_if_shared(v));
        Self {
            stack: e.stack.iter().map(cell).collect(),
            args: e.args().iter().map(cell).collect(),
            locals: e.locals().iter().map(cell).collect(),
        }
    }

    /// The state at a `leave` target: the stack is empty and every argument
    /// and local is ⊤, since a `finally` handler the `leave` runs on its way
    /// may have changed any of them.
    fn after_leave(&self) -> Self {
        Self {
            stack: Vec::new(),
            args: vec![Lattice::top(); self.args.len()],
            locals: vec![Lattice::top(); self.locals.len()],
        }
    }
}

/// `value`, or [`Value::Unknown`] when it refers to storage the emulator
/// mutates in place and shares by reference (its `Rc`): an array, an object, a
/// native object, a box that can be written through, or a pointer into one.
/// A state stored at a block boundary must not hold such a reference — it
/// would alias the storage of every other state cloned from it, so a store on
/// one path would show on another, and comparing two states by reference
/// identity would miss the change. Immutable values (numbers, strings, a
/// box of a number) and slot references (`LocalRef`/`ArgRef`/`StaticRef`,
/// which name a slot of the state itself) are kept.
fn opaque_if_shared(value: &Value) -> Value {
    if is_shared_storage(value) {
        Value::Unknown
    } else {
        value.clone()
    }
}

/// Whether `value` refers to storage the emulator mutates in place (see
/// [`opaque_if_shared`]).
fn is_shared_storage(value: &Value) -> bool {
    match value {
        Value::Array(_)
        | Value::ElemRef(..)
        | Value::BytePtr(..)
        | Value::Native(_)
        | Value::Object(_)
        | Value::FieldRef(..)
        | Value::BoxRef(_)
        | Value::TypedRef(_) => true,
        // A box of a struct holds the struct's (mutable) object.
        Value::Boxed(boxed) => is_shared_storage(&boxed.value),
        Value::Unknown
        | Value::Null
        | Value::I32(_)
        | Value::I64(_)
        | Value::F64(..)
        | Value::Str(_)
        | Value::Encoding(_)
        | Value::LocalRef(_)
        | Value::ArgRef(_)
        | Value::StaticRef(_)
        | Value::Bcl(_)
        // A `System.Type` is immutable once made.
        | Value::Type(_) => false,
    }
}

/// Element-wise [`Lattice::merge`] over the common prefix of two cell vectors.
fn merge_cells(a: &[Lattice], b: &[Lattice]) -> Vec<Lattice> {
    let n = a.len().min(b.len());
    (0..n).map(|i| a[i].merge(&b[i])).collect()
}

/// The result of a dataflow analysis: the entry state computed for each block, or
/// `None` for a block the fixpoint never reached (⊥).
#[derive(Debug, Clone)]
pub struct Analysis {
    entry_states: Vec<Option<State>>,
}

impl Analysis {
    /// The merged entry state of block `b`, or `None` if the block is unreachable
    /// from the analysis root (its state stayed ⊥).
    pub fn entry(&self, b: BlockId) -> Option<&State> {
        self.entry_states.get(b).and_then(Option::as_ref)
    }
}

/// Runs the worklist fixpoint over `blocks` from `entry` (the entry state of
/// block 0), returning the merged entry state of every block.
///
/// Each block's transfer function is the hao-vm [`Emulator`] run from that block's
/// current entry state over the block's instructions (terminator included); the
/// resulting exit state is joined into every successor's entry state. A successor
/// whose entry state changes is re-queued. The lattice has finite height and the
/// stack depth only ever shrinks, so the iteration always terminates.
///
/// The same exit state flows to *both* arms of a conditional branch (the analysis
/// does not split on the branch condition) — a sound over-approximation.
pub fn analyze(blocks: &Blocks, entry: State) -> Analysis {
    let n = blocks.blocks.len();
    let mut entry_states: Vec<Option<State>> = vec![None; n];
    if n == 0 {
        return Analysis { entry_states };
    }
    let mut queued = vec![false; n];
    let mut work: VecDeque<BlockId> = VecDeque::new();

    // An exception handler is entered by the runtime from anywhere in its
    // protected region, so it starts from ⊤ locals and arguments, with the
    // exception object (⊤) on the stack where one is pushed.
    for (handler, stack) in blocks.handler_entries() {
        if handler >= n {
            continue;
        }
        let mut seeded = State::entry(entry.args.len(), entry.locals.len());
        if stack == HandlerEntryStack::Exception {
            seeded.stack.push(Lattice::top());
        }
        entry_states[handler] = Some(match &entry_states[handler] {
            Some(cur) => cur.merge(&seeded),
            None => seeded,
        });
        if !queued[handler] {
            queued[handler] = true;
            work.push_back(handler);
        }
    }
    entry_states[0] = Some(match &entry_states[0] {
        Some(cur) => cur.merge(&entry),
        None => entry,
    });
    if !queued[0] {
        queued[0] = true;
        work.push_front(0);
    }

    while let Some(b) = work.pop_front() {
        queued[b] = false;
        // Invariant: a queued block always has a (non-⊥) entry state.
        let state = entry_states[b]
            .clone()
            .expect("a queued block has an entry state");
        let mut exit = transfer(&blocks.blocks[b], &state);
        if ends_in_leave(&blocks.blocks[b]) {
            exit = exit.after_leave();
        }

        for s in successors(&blocks.blocks[b]) {
            if s >= n {
                continue; // the half-open EH sentinel / a dropped edge
            }
            let merged = match &entry_states[s] {
                None => exit.clone(),
                Some(cur) => cur.merge(&exit),
            };
            if entry_states[s].as_ref() != Some(&merged) {
                entry_states[s] = Some(merged);
                if !queued[s] {
                    queued[s] = true;
                    work.push_back(s);
                }
            }
        }
    }

    Analysis { entry_states }
}

/// The straight-line transfer function for one block: seed the emulator from the
/// block's entry state, emulate every instruction (the terminator included, so the
/// exit stack reflects a popped branch condition), and read the result back.
fn transfer(block: &Block, entry: &State) -> State {
    let mut e = entry.to_emulator();
    for insn in &block.instructions {
        e.emulate(insn);
    }
    State::from_emulator(&e)
}

/// Whether `block` exits its protected region with `leave`.
fn ends_in_leave(block: &Block) -> bool {
    block
        .instructions
        .last()
        .is_some_and(|i| matches!(i.opcode, OpCode::Leave | OpCode::Leave_S))
}

/// A block's successors: its fall-through edge, then its explicit targets.
fn successors(block: &Block) -> impl Iterator<Item = BlockId> + '_ {
    block
        .fall_through
        .into_iter()
        .chain(block.targets.iter().copied())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::blocks::Blocks;
    use hao::dotnet::il::Emitter;
    use hao::dotnet::signature::TypeSig;

    #[test]
    fn lattice_merge_equal_survives_differing_tops() {
        let a = Lattice::known(Value::I32(7));
        let b = Lattice::known(Value::I32(7));
        // Equal concretes survive the merge.
        assert_eq!(a.merge(&b), Lattice::known(Value::I32(7)));

        // Differing concretes go to ⊤.
        let c = Lattice::known(Value::I32(9));
        assert_eq!(a.merge(&c), Lattice::top());

        // Concrete ⊔ ⊤ = ⊤.
        assert_eq!(a.merge(&Lattice::top()), Lattice::top());

        // ⊥ is the identity.
        assert_eq!(Lattice::bottom().merge(&a), a);
        assert_eq!(a.merge(&Lattice::bottom()), a);
        assert_eq!(
            Lattice::bottom().merge(&Lattice::bottom()),
            Lattice::bottom()
        );
    }

    /// A diamond CFG: entry branches to two arms, both of which store the *same*
    /// constant into a local, then both jump to a join block. The join's entry
    /// state must carry that constant (it is constant on both paths).
    #[test]
    fn fixpoint_folds_value_constant_on_all_arms() {
        let body = Emitter::build(|e| {
            let l = e.declare_local(TypeSig::INT32);
            let arm_b = e.label();
            let join = e.label();

            // entry: if (arg0) goto arm_b; else fall through to arm_a
            e.ldarg(0);
            e.branch(OpCode::Brtrue, arm_b);
            // arm_a: l = 42; goto join
            e.ldc_i4(42);
            e.stloc(l);
            e.branch(OpCode::Br, join);
            // arm_b: l = 42; goto join
            e.mark(arm_b);
            e.ldc_i4(42);
            e.stloc(l);
            e.branch(OpCode::Br, join);
            // join: return l
            e.mark(join);
            e.ldloc(l);
            e.ret();
        });

        let blocks = Blocks::from_body(&body);
        // Blocks: 0=entry, 1=arm_a, 2=arm_b, 3=join.
        let analysis = analyze(&blocks, State::entry(1, blocks.locals.len()));
        let join = &analysis.entry(3).expect("join reached").locals[0];
        assert_eq!(*join, Lattice::known(Value::I32(42)));
    }

    /// The same diamond, but the two arms store *different* constants. The join's
    /// entry state must merge them to ⊤ — no constant is recoverable.
    #[test]
    fn fixpoint_merges_differing_arms_to_top() {
        let body = Emitter::build(|e| {
            let l = e.declare_local(TypeSig::INT32);
            let arm_b = e.label();
            let join = e.label();

            e.ldarg(0);
            e.branch(OpCode::Brtrue, arm_b);
            e.ldc_i4(42);
            e.stloc(l);
            e.branch(OpCode::Br, join);
            e.mark(arm_b);
            e.ldc_i4(7);
            e.stloc(l);
            e.branch(OpCode::Br, join);
            e.mark(join);
            e.ldloc(l);
            e.ret();
        });

        let blocks = Blocks::from_body(&body);
        let analysis = analyze(&blocks, State::entry(1, blocks.locals.len()));
        let join = &analysis.entry(3).expect("join reached").locals[0];
        assert_eq!(*join, Lattice::top());
    }

    /// A loop (back-edge) must reach a fixpoint: a counter incremented each
    /// iteration is not a single constant at the loop header, so it settles at ⊤
    /// rather than iterating forever.
    #[test]
    fn fixpoint_terminates_over_loop() {
        let body = Emitter::build(|e| {
            let i = e.declare_local(TypeSig::INT32);
            let top = e.label();

            // i = 0; goto top
            e.ldc_i4(0);
            e.stloc(i);
            // top: i = i + 1; if (arg0) goto top; else return
            e.mark(top);
            e.ldloc(i);
            e.ldc_i4(1);
            e.op(OpCode::Add);
            e.stloc(i);
            e.ldarg(0);
            e.branch(OpCode::Brtrue, top);
            e.ret();
        });

        let blocks = Blocks::from_body(&body);
        let analysis = analyze(&blocks, State::entry(1, blocks.locals.len()));
        // Block 1 is the loop header; the counter is 1 on the first entry and 2+
        // on the back-edge, so it merges to ⊤ (and the analysis terminates).
        let header = analysis.entry(1).expect("loop header reached");
        assert_eq!(header.locals[0], Lattice::top());
    }

    #[test]
    fn unreachable_block_has_no_state() {
        // entry returns immediately; a trailing block is never reached.
        let body = Emitter::build(|e| {
            let dead = e.label();
            e.ldc_i4(0);
            e.ret();
            e.mark(dead);
            e.ldc_i4(1);
            e.ret();
        });
        let blocks = Blocks::from_body(&body);
        let analysis = analyze(&blocks, State::entry(0, blocks.locals.len()));
        assert!(analysis.entry(0).is_some());
        assert!(analysis.entry(1).is_none(), "the dead block stays ⊥");
    }

    /// An array stored on one path must not show up on another: the state at a
    /// block boundary holds no reference to emulator-owned storage.
    #[test]
    fn arrays_do_not_cross_block_boundaries() {
        let body = Emitter::build(|e| {
            let b = e.declare_local(TypeSig::sz_array(TypeSig::INT32));
            let join = e.label();
            // `new int[1]`; the emulator needs no element-type token.
            e.ldc_i4(1);
            e.emit(hao::dotnet::il::Instruction::new(
                OpCode::Newarr,
                hao::dotnet::il::Operand::None,
            ));
            e.stloc(b);
            e.ldarg(0);
            e.branch(OpCode::Brfalse, join);
            e.ldloc(b);
            e.ldc_i4(0);
            e.ldc_i4(1);
            e.op(OpCode::Stelem_I4);
            e.mark(join);
            e.ldloc(b);
            e.op(OpCode::Pop);
            e.ret();
        });
        let blocks = Blocks::from_body(&body);
        let analysis = analyze(&blocks, State::entry(1, blocks.locals.len()));
        let join = analysis
            .entry(blocks.blocks.len() - 1)
            .expect("join reached");
        assert_eq!(join.locals[0], Lattice::top());
    }

    /// A catch handler starts from ⊤ locals with the exception on the stack,
    /// and a `leave` target sees ⊤ locals (a `finally` may have run).
    #[test]
    fn handlers_and_leave_targets_start_from_top() {
        let body = Emitter::build(|e| {
            let x = e.declare_local(TypeSig::INT32);
            let (try_start, handler_start, end) = (e.label(), e.label(), e.label());
            e.ldc_i4(0);
            e.stloc(x);
            e.mark(try_start);
            e.ldc_i4(1);
            e.stloc(x);
            e.branch(OpCode::Leave, end);
            e.mark(handler_start);
            e.ldc_i4(2);
            e.stloc(x);
            e.op(OpCode::Endfinally);
            e.mark(end);
            e.exception_handler(None, try_start, handler_start, handler_start, end);
            e.ldloc(x);
            e.ret();
        });
        let blocks = Blocks::from_body(&body);
        let analysis = analyze(&blocks, State::entry(0, blocks.locals.len()));
        // Blocks: 0 = `x = 0`, 1 = try, 2 = finally, 3 = after.
        let handler = analysis.entry(2).expect("the finally handler is analyzed");
        assert_eq!(handler.locals[0], Lattice::top());
        assert!(handler.stack.is_empty());
        let after = analysis.entry(3).expect("the leave target is reached");
        assert_eq!(after.locals[0], Lattice::top());
    }
}
