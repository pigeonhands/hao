//! C3: handler-semantic VM ISA recovery.
//!
//! [`isa`](super::isa) owns the per-build *tag permutation*, operand cipher and
//! keystream — the framing. What each canonical opcode index *means* is not baked
//! in: this module recovers the index→semantics map by reading the interpreter's
//! `Run` dispatch `switch` and the bodies of its handlers, and [`decode_all`]
//! drives the decode with it. So a VM that keeps the same framing (1-byte tag +
//! fixed little-endian operands), stack model and `switch` dispatch but numbers
//! its opcodes differently — or writes its handlers differently — is still
//! devirtualized, where a hardcoded opcode table would mis-decode it.
//!
//! Recovery is name-independent (it keys on body *shape* and unstrippable BCL
//! anchors, never on method names) and all-or-nothing: a single [`Semantic::Unknown`]
//! handler means the whole model is rejected and the VM is left virtualized rather
//! than mis-lifted.
//!
//! ## How a handler is classified
//!
//! Each `switch` case is a small block sub-graph that ends by looping back to the
//! dispatch head (or returning). Its calls resolve to the interpreter's own
//! helpers, which **self-identify by shape**:
//!
//! - a *reader* loads a static `byte[]` (the `Code` blob) and assembles N
//!   `ldelem.u1` bytes — N is the operand width;
//! - *push/pop* touch the operand stack — a static `object[]`, or one the
//!   dispatcher owns and passes as an argument — with `stelem.ref`/`ldelem.ref`; a push that first `box`es pins the constant width
//!   (`Int32`/`Int64`/`Single`/`Double`);
//! - an *ALU* helper runs an `isinst` type dispatch and applies one characteristic
//!   CIL op per path — recovered by an ordered scan (paths emit Int, Long, Double,
//!   Single), with an `ldc.i4.0; ceq` pair marking a negated compare (`bge`/`ble`);
//! - *field*/*call*/*string* helpers anchor on `FieldInfo.Get/SetValue`,
//!   `MethodBase`/`ConstructorInfo.Invoke`, or a static `string[]` read.
//!
//! The case's control shape then disambiguates the rest: a trailing push of a
//! compare result means `ceq`-family vs a conditional `ip` assignment means a
//! branch, with the true-edge's reader presence giving the branch polarity.

mod classify;
mod decode;
mod helpers;
#[cfg(test)]
mod tests;

pub(crate) use decode::decode_all;

use classify::*;
use helpers::*;

use crate::engine::vm::{is_run_shape, loaded_arg, loaded_local, stored_local};
use crate::prelude::*;
use hao::dotnet::entries::{Entry, TypeDef};
use hao::dotnet::il::{Const, SlotAccess};

/// A name-neutral classification of one VM opcode, in 1:1 correspondence with the
/// [`VmInstr`](super::isa::VmInstr) variants (minus their operands, which the
/// operand layout supplies). [`Unknown`](Semantic::Unknown) is the soundness
/// escape hatch: any handler that does not match a recognizer classifies as
/// `Unknown` and poisons the whole model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Semantic {
    Nop,
    Pop,
    Dup,
    LdNull,
    LdcI4,
    LdcI8,
    LdcR4,
    LdcR8,
    Ldarg,
    Starg,
    Ldloc,
    Stloc,
    Add,
    Sub,
    Mul,
    Div,
    DivUn,
    Rem,
    RemUn,
    And,
    Or,
    Xor,
    Shl,
    Shr,
    ShrUn,
    Neg,
    Not,
    ConvI4,
    ConvI8,
    ConvU4,
    ConvU8,
    ConvU1,
    ConvU2,
    ConvR4,
    ConvR8,
    ConvRUn,
    Ceq,
    Cgt,
    CgtUn,
    Clt,
    CltUn,
    Br,
    Brtrue,
    Brfalse,
    Beq,
    BneUn,
    Bge,
    BgeUn,
    Bgt,
    BgtUn,
    Ble,
    BleUn,
    Blt,
    BltUn,
    Switch,
    Call,
    Ldfld,
    Ldsfld,
    Stsfld,
    Stfld,
    Ldstr,
    Ret,
    /// No recognizer matched — rejects the whole model.
    Unknown,
}

/// The recovered opcode model: `semantics[k]` is the meaning of canonical opcode
/// index `k` (the value `OpMap` maps a fetched tag back to), in the interpreter's
/// own `switch` order.
#[derive(Debug, Clone)]
pub(crate) struct RecoveredModel {
    pub(crate) semantics: Vec<Semantic>,
    /// How many bytes precede a method's first opcode: the frame header the
    /// dispatcher reads (its array sizes) before entering the loop.
    pub(crate) header_len: u32,
}

impl RecoveredModel {
    /// Whether every handler was classified (no [`Semantic::Unknown`]). The
    /// devirtualizer uses this as its hard soundness gate.
    pub(crate) fn is_complete(&self) -> bool {
        !self.semantics.contains(&Semantic::Unknown)
    }
}

/// Recovers the opcode semantics of the interpreter `haovm` by analysing its
/// `Run` dispatch `switch` and handler bodies. `None` when the dispatch shape
/// isn't found (not a recognizable `switch`-dispatch VM); the returned model may
/// still contain [`Semantic::Unknown`] entries — callers gate on
/// [`RecoveredModel::is_complete`].
pub(crate) fn recover_model(haovm: &Entry<TypeDef>) -> Option<RecoveredModel> {
    let td = haovm.get();
    // The dispatch worker is the run-shaped method that carries the `switch`.
    // It may be a separate method the public entry delegates to (an entry that
    // wraps the dispatch in a try/finally to restore the stack pointer), so pick
    // the run-shaped method whose body actually contains the switch, not merely
    // the first run-shaped one.
    let run = td
        .methods
        .iter()
        .filter(|m| is_run_shape(&m.get()))
        .find(|m| {
            m.get()
                .body
                .as_ref()
                .is_some_and(|b| b.instructions.iter().any(|i| i.opcode == OpCode::Switch))
        })
        .or_else(|| td.methods.iter().find(|m| is_run_shape(&m.get())))?;
    let run = run.get();
    let body = run.body.as_ref()?;
    let blocks = Blocks::from_body(body).ok()?;

    // The dispatch is the single block ending in a `switch`; its `targets` are the
    // case entry blocks in canonical-index order.
    let dispatch_id = blocks.block_ids().find(|&id| {
        blocks[id]
            .instructions
            .last()
            .is_some_and(|i| i.opcode == OpCode::Switch)
    })?;
    let case_entries = blocks[dispatch_id].targets().to_vec();
    if case_entries.is_empty() {
        return None;
    }

    // Slot handlers index one of two `object[]`s: the locals array (built by a
    // `newarr` in the prologue) or the `args` parameter (spilled into a local).
    // Both are recovered from the prologue so the two can be told apart.
    let slots = SlotLocals {
        locals: find_locals_array_local(body),
        args: find_args_local(body),
    };

    let semantics = case_entries
        .iter()
        .map(|&entry| classify_case(&blocks, dispatch_id, entry, haovm, slots))
        .collect();

    Some(RecoveredModel {
        semantics,
        header_len: header_len(&blocks, dispatch_id, haovm),
    })
}

/// The two `object[]` locals a slot handler may index: the VM's locals array and
/// the `args` parameter (spilled into a local by the dispatch prologue).
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct SlotLocals {
    locals: Option<u16>,
    args: Option<u16>,
}

/// The local index the Run prologue stores its freshly-`newarr`ed locals array
/// into (`newarr <object>` immediately followed by a `stloc`).
///
/// An operand stack the dispatcher owns is allocated the same way, but it is
/// only ever handed to helpers together with the address of its pointer, never
/// indexed by the dispatcher itself.
pub(super) fn find_locals_array_local(body: &MethodBody) -> Option<u16> {
    let instrs = &body.instructions;
    let passed_with_pointer = |local: u16| {
        instrs.windows(2).any(|w| {
            loaded_local(&w[0]) == Some(local)
                && matches!(w[1].local_access(), Some((SlotAccess::Address, _)))
        })
    };
    instrs
        .windows(2)
        .filter(|w| w[0].opcode == OpCode::Newarr)
        .filter_map(|w| stored_local(&w[1]))
        .find(|&local| !passed_with_pointer(local))
}

/// The bytes the prologue consumes before the dispatch loop: the constants it
/// adds to the instruction pointer, which is the local the loop fetches its
/// opcode byte through.
pub(super) fn header_len(blocks: &Blocks, dispatch_id: BlockId, haovm: &Entry<TypeDef>) -> u32 {
    let fetches_through = |instrs: &[Instruction]| {
        instrs.windows(2).find_map(|w| {
            (helper_of(&w[1], haovm) == Some(Helper::Reader(1)))
                .then(|| loaded_local(&w[0]))
                .flatten()
        })
    };
    let entry = blocks.entry();
    if entry == dispatch_id {
        return 0;
    }
    let Some(ip) = fetches_through(&blocks[dispatch_id].instructions) else {
        return 0;
    };
    blocks[entry]
        .instructions
        .windows(4)
        .filter_map(|w| match w[1].const_value() {
            Some(Const::I4(n))
                if loaded_local(&w[0]) == Some(ip)
                    && w[2].opcode == OpCode::Add
                    && stored_local(&w[3]) == Some(ip) =>
            {
                u32::try_from(n).ok()
            }
            _ => None,
        })
        .sum()
}

/// The local index the Run prologue spills its `args` parameter (arg 1) into
/// (`ldarg.1; stloc A`). Handlers read `args` through this local, not `ldarg`.
pub(super) fn find_args_local(body: &MethodBody) -> Option<u16> {
    body.instructions
        .windows(2)
        .find_map(|w| (loaded_arg(&w[0]) == Some(1)).then(|| stored_local(&w[1]))?)
}

/// Collects the instructions of one `switch` case: every block reachable from the
/// case entry without re-entering the dispatch block (the loop-back), in block
/// order, flattened.
pub(super) fn case_blocks(blocks: &Blocks, dispatch_id: BlockId, entry: BlockId) -> Vec<BlockId> {
    let mut seen = Vec::new();
    let mut stack = vec![entry];
    while let Some(id) = stack.pop() {
        if id == dispatch_id || seen.contains(&id) {
            continue;
        }
        seen.push(id);
        for succ in blocks.successors(id) {
            if succ != dispatch_id && !seen.contains(&succ) {
                stack.push(succ);
            }
        }
    }
    seen.sort_unstable();
    seen
}
