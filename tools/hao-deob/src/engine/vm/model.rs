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

use super::isa::{
    read_i32, read_i64, read_u16, read_u32, read_u8, IsaError, OperandCipher, TagPermutation,
    VmInstr,
};
use super::{
    classify_elem, is_i4, is_run_shape, loaded_arg, loaded_local, sig_is_object, stored_local,
    ElemKind,
};
use crate::prelude::*;
use hao::dotnet::entries::{Entry, Method, TypeDef};
use hao::dotnet::il::{Const, SlotAccess};
use hao::dotnet::signature::TypeSig;
use hao::prelude::well_known::{
    ConstructorInfoMethod, FieldInfoMethod, MethodBaseMethod, SystemReflectionType, SystemType,
    WellKnown, WellKnownMethod,
};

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
struct SlotLocals {
    locals: Option<u16>,
    args: Option<u16>,
}

/// The local index the Run prologue stores its freshly-`newarr`ed locals array
/// into (`newarr <object>` immediately followed by a `stloc`).
///
/// An operand stack the dispatcher owns is allocated the same way, but it is
/// only ever handed to helpers together with the address of its pointer, never
/// indexed by the dispatcher itself.
fn find_locals_array_local(body: &MethodBody) -> Option<u16> {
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
fn header_len(blocks: &Blocks, dispatch_id: BlockId, haovm: &Entry<TypeDef>) -> u32 {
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
fn find_args_local(body: &MethodBody) -> Option<u16> {
    body.instructions
        .windows(2)
        .find_map(|w| (loaded_arg(&w[0]) == Some(1)).then(|| stored_local(&w[1]))?)
}

/// Collects the instructions of one `switch` case: every block reachable from the
/// case entry without re-entering the dispatch block (the loop-back), in block
/// order, flattened.
fn case_blocks(blocks: &Blocks, dispatch_id: BlockId, entry: BlockId) -> Vec<BlockId> {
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

/// A resolved interpreter helper, identified by the **shape** of its body (never
/// its name): enough to classify the case that calls it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Helper {
    /// Assembles `width` little-endian bytes out of the `Code` blob.
    Reader(u8),
    /// Pushes an `object` onto the operand stack (no box).
    Push,
    /// Pushes a boxed primitive — the constant's CIL width.
    PushBoxed(SystemType),
    /// Pops an `object`.
    Pop,
    /// Pops and unboxes to `int32`.
    PopI4,
    /// Pops a value and returns 0/1 (a branch condition).
    PopBool,
    /// A polymorphic ALU helper applying one characteristic CIL op per type path.
    Alu(AluOp),
    /// `FieldInfo.GetValue` — `static` iff the receiver is `null`.
    FieldGet { is_static: bool },
    /// `FieldInfo.SetValue` — `static` iff the receiver is `null`.
    FieldSet { is_static: bool },
    /// `MethodBase`/`ConstructorInfo.Invoke`.
    Invoke,
    /// Pushes a string from the static `string[]` table.
    LoadStr,
    /// Recognized as a helper but not one the classifier needs to name.
    Other,
}

/// The characteristic CIL op(s) an ALU helper applies. A plain op for
/// arithmetic/convert/direct-compare; an `(int_op, float_op)` pair for a negated
/// compare (`bge`/`ble` and their `.un` forms, which have no direct CIL opcode).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AluOp {
    Op(OpCode),
    NegCmp(OpCode, OpCode),
}

/// Classifies one handler case into its [`Semantic`].
fn classify_case(
    blocks: &Blocks,
    dispatch_id: BlockId,
    entry: BlockId,
    haovm: &Entry<TypeDef>,
    slots: SlotLocals,
) -> Semantic {
    let block_ids = case_blocks(blocks, dispatch_id, entry);
    let instrs: Vec<&Instruction> = block_ids
        .iter()
        .flat_map(|&id| blocks[id].instructions.iter())
        .collect();

    // The ordered helper calls the case makes.
    let calls: Vec<Helper> = instrs.iter().filter_map(|i| helper_of(i, haovm)).collect();

    let has_ret = block_ids.iter().any(|&id| {
        blocks[id]
            .instructions
            .iter()
            .any(|i| i.opcode == OpCode::Ret)
    });
    let has_ldnull = instrs.iter().any(|i| i.opcode == OpCode::Ldnull);
    let has_cond = block_ids.iter().any(|&id| {
        blocks[id]
            .instructions
            .last()
            .is_some_and(|i| is_cond_branch(i.opcode))
    });

    // Ret: the only handler that returns out of the dispatch loop.
    if has_ret {
        return Semantic::Ret;
    }

    // Reflection-anchored handlers (call / field / string).
    if calls.contains(&Helper::Invoke) {
        return Semantic::Call;
    }
    for h in &calls {
        match *h {
            Helper::FieldGet { is_static } => {
                return if is_static {
                    Semantic::Ldsfld
                } else {
                    Semantic::Ldfld
                }
            }
            Helper::FieldSet { is_static } => {
                return if is_static {
                    Semantic::Stsfld
                } else {
                    Semantic::Stfld
                }
            }
            Helper::LoadStr => return Semantic::Ldstr,
            _ => {}
        }
    }

    // Branch on a popped boolean: brtrue / brfalse by polarity.
    if calls.contains(&Helper::PopBool) {
        return match branch_true_reads(blocks, &block_ids, haovm) {
            Some(true) => Semantic::Brtrue,
            Some(false) => Semantic::Brfalse,
            None => Semantic::Unknown,
        };
    }

    // ALU: a single characteristic op.
    let alu = calls.iter().find_map(|h| match h {
        Helper::Alu(op) => Some(*op),
        _ => None,
    });
    if let Some(op) = alu {
        let pushes_result = calls.iter().any(|h| matches!(h, Helper::PushBoxed(_)));
        if has_cond {
            // Compare feeding a conditional `ip`: a branch-compare.
            return branch_compare(op, branch_true_reads(blocks, &block_ids, haovm));
        }
        if pushes_result {
            // Compare whose 0/1 result is pushed: ceq / cgt / clt family.
            return compare_semantic(op);
        }
        // Standalone: arithmetic / convert / neg / not.
        return alu_semantic(op);
    }

    // Reader + boxed push: a load-constant, width from the box type.
    if let Some(prim) = calls.iter().find_map(|h| match h {
        Helper::PushBoxed(p) => Some(*p),
        _ => None,
    }) {
        return match prim {
            SystemType::Int32 => Semantic::LdcI4,
            SystemType::Int64 => Semantic::LdcI8,
            SystemType::Single => Semantic::LdcR4,
            SystemType::Double => Semantic::LdcR8,
            _ => Semantic::Unknown,
        };
    }

    // Slot access: reader(u16) + an array load/store against `args` or the locals
    // array, with push (load) or pop (store).
    if calls.iter().any(|h| matches!(h, Helper::Reader(_))) {
        if let Some(sem) = slot_semantic(&instrs, &calls, slots) {
            return sem;
        }
    }

    // Switch: reader(i4 count) + pop index + a range test, no ALU.
    if calls.contains(&Helper::PopI4) && has_cond {
        return Semantic::Switch;
    }

    // Unconditional target read, no stack effect: br.
    if matches!(calls.as_slice(), [Helper::Reader(4)]) && !has_cond {
        return Semantic::Br;
    }

    // Pure stack shuffles.
    match calls.as_slice() {
        [] if !has_ldnull => Semantic::Nop,
        [Helper::Push] if has_ldnull => Semantic::LdNull,
        [Helper::Pop] => Semantic::Pop,
        [Helper::Pop, Helper::Push, Helper::Push] => Semantic::Dup,
        _ => Semantic::Unknown,
    }
}

/// Maps a standalone ALU op (no pushed compare result, no branch) to its
/// arithmetic / convert / unary semantic.
fn alu_semantic(op: AluOp) -> Semantic {
    let AluOp::Op(cil) = op else {
        return Semantic::Unknown;
    };
    match cil {
        OpCode::Add => Semantic::Add,
        OpCode::Sub => Semantic::Sub,
        OpCode::Mul => Semantic::Mul,
        OpCode::Div => Semantic::Div,
        OpCode::Div_Un => Semantic::DivUn,
        OpCode::Rem => Semantic::Rem,
        OpCode::Rem_Un => Semantic::RemUn,
        OpCode::And => Semantic::And,
        OpCode::Or => Semantic::Or,
        OpCode::Xor => Semantic::Xor,
        OpCode::Shl => Semantic::Shl,
        OpCode::Shr => Semantic::Shr,
        OpCode::Shr_Un => Semantic::ShrUn,
        OpCode::Neg => Semantic::Neg,
        OpCode::Not => Semantic::Not,
        OpCode::Conv_I4 => Semantic::ConvI4,
        OpCode::Conv_I8 => Semantic::ConvI8,
        OpCode::Conv_U4 => Semantic::ConvU4,
        OpCode::Conv_U8 => Semantic::ConvU8,
        OpCode::Conv_U1 => Semantic::ConvU1,
        OpCode::Conv_U2 => Semantic::ConvU2,
        OpCode::Conv_R4 => Semantic::ConvR4,
        OpCode::Conv_R8 => Semantic::ConvR8,
        OpCode::Conv_R_Un => Semantic::ConvRUn,
        _ => Semantic::Unknown,
    }
}

/// Maps a compare op whose 0/1 result is pushed to a `c*` semantic.
fn compare_semantic(op: AluOp) -> Semantic {
    match op {
        AluOp::Op(OpCode::Ceq) => Semantic::Ceq,
        AluOp::Op(OpCode::Cgt) => Semantic::Cgt,
        AluOp::Op(OpCode::Cgt_Un) => Semantic::CgtUn,
        AluOp::Op(OpCode::Clt) => Semantic::Clt,
        AluOp::Op(OpCode::Clt_Un) => Semantic::CltUn,
        _ => Semantic::Unknown,
    }
}

/// Maps a compare op feeding a conditional `ip` to a branch-compare, using the
/// branch polarity (`true_reads`: does the comparison-true edge take the jump?).
fn branch_compare(op: AluOp, true_reads: Option<bool>) -> Semantic {
    let Some(true_reads) = true_reads else {
        return Semantic::Unknown;
    };
    match op {
        // Equality is the one kind hao-obf emits in both polarities.
        AluOp::Op(OpCode::Ceq) => {
            if true_reads {
                Semantic::Beq
            } else {
                Semantic::BneUn
            }
        }
        _ if !true_reads => Semantic::Unknown,
        AluOp::Op(OpCode::Cgt) => Semantic::Bgt,
        AluOp::Op(OpCode::Cgt_Un) => Semantic::BgtUn,
        AluOp::Op(OpCode::Clt) => Semantic::Blt,
        AluOp::Op(OpCode::Clt_Un) => Semantic::BltUn,
        // Negated compares: `bge = !(a < b)`, `ble = !(a > b)`, with the `.un`
        // variants swapping which side is the unordered float compare. Recovered
        // as `(int_op, float_op)`.
        AluOp::NegCmp(OpCode::Clt, OpCode::Clt_Un) => Semantic::Bge,
        AluOp::NegCmp(OpCode::Clt_Un, OpCode::Clt) => Semantic::BgeUn,
        AluOp::NegCmp(OpCode::Cgt, OpCode::Cgt_Un) => Semantic::Ble,
        AluOp::NegCmp(OpCode::Cgt_Un, OpCode::Cgt) => Semantic::BleUn,
        _ => Semantic::Unknown,
    }
}

/// Classifies a slot handler (`ldarg`/`starg`/`ldloc`/`stloc`) from its array
/// base (`args` = Run param 1, or the locals array local) and direction
/// (push = load, pop = store).
fn slot_semantic(instrs: &[&Instruction], calls: &[Helper], slots: SlotLocals) -> Option<Semantic> {
    let is_store = calls.iter().any(|h| matches!(h, Helper::Pop));
    let is_load = calls
        .iter()
        .any(|h| matches!(h, Helper::Push | Helper::PushBoxed(_)));

    // `args` is read either directly (`ldarg.1`) or through its spilled local;
    // the locals array only through its local.
    let reads_args = instrs.iter().any(|i| {
        loaded_arg(i) == Some(1) || (slots.args.is_some() && loaded_local(i) == slots.args)
    });
    let reads_locals =
        slots.locals.is_some() && instrs.iter().any(|i| loaded_local(i) == slots.locals);

    let is_arg = match (reads_args, reads_locals) {
        (true, false) => true,
        (false, true) => false,
        _ => return None,
    };
    match (is_arg, is_load, is_store) {
        (true, true, false) => Some(Semantic::Ldarg),
        (true, false, true) => Some(Semantic::Starg),
        (false, true, false) => Some(Semantic::Ldloc),
        (false, false, true) => Some(Semantic::Stloc),
        _ => None,
    }
}

/// For a handler with a conditional `ip` selection, whether the comparison-true
/// edge is the one that reads a jump target (`ip = read_i4`) rather than skipping
/// it (`ip += 4`). `None` if no conditional branch is found.
fn branch_true_reads(
    blocks: &Blocks,
    block_ids: &[BlockId],
    haovm: &Entry<TypeDef>,
) -> Option<bool> {
    let test = block_ids.iter().copied().find(|&id| {
        blocks[id]
            .instructions
            .last()
            .is_some_and(|i| is_cond_branch(i.opcode))
    })?;
    let b = &blocks[test];
    let last = b.instructions.last()?;
    // The taken edge is `targets[0]`; the fall-through is the other side.
    let taken = *b.targets().first()?;
    let not_taken = b.fall_through()?;
    let (true_succ, _) = if branches_when_true(last.opcode) {
        (taken, not_taken)
    } else {
        (not_taken, taken)
    };
    // The reader side assembles a 4-byte jump target; the skip side does not.
    Some(block_reads_i4(blocks, true_succ, haovm))
}

/// Whether the block calls a 4-byte reader (`ip = read_i4(ip)`).
fn block_reads_i4(blocks: &Blocks, id: BlockId, haovm: &Entry<TypeDef>) -> bool {
    blocks[id]
        .instructions
        .iter()
        .any(|i| helper_of(i, haovm) == Some(Helper::Reader(4)))
}

/// Whether `op` is a conditional branch (`brtrue`/`brfalse`, long or short).
fn is_cond_branch(op: OpCode) -> bool {
    matches!(
        op,
        OpCode::Brtrue | OpCode::Brtrue_S | OpCode::Brfalse | OpCode::Brfalse_S
    )
}

/// Whether a conditional branch takes its `targets[0]` edge when the condition is
/// non-zero (`brtrue`) rather than zero (`brfalse`).
fn branches_when_true(op: OpCode) -> bool {
    matches!(op, OpCode::Brtrue | OpCode::Brtrue_S)
}

/// Resolves a call instruction to the interpreter helper it invokes, by the
/// **shape** of that helper's body. `None` for non-calls and unrecognized calls.
fn helper_of(insn: &Instruction, haovm: &Entry<TypeDef>) -> Option<Helper> {
    let MemberToken::Method(entry) = insn.callee()? else {
        return None;
    };
    // Only the interpreter's own methods are helpers.
    let md = entry.get();
    if !declared_in(&md, haovm) {
        return None;
    }
    classify_helper(&md)
}

/// Whether method `md` is declared on the interpreter type `haovm`.
fn declared_in(md: &Method, haovm: &Entry<TypeDef>) -> bool {
    md.declaring_type.upgrade().is_some_and(|t| &t == haovm)
}

/// Classifies an interpreter helper by its body shape.
fn classify_helper(md: &Method) -> Option<Helper> {
    let body = md.body.as_ref()?;
    let instrs = &body.instructions;

    let has_isinst = instrs.iter().any(|i| i.opcode == OpCode::Isinst);
    let has_stelem_ref = instrs.iter().any(|i| i.opcode == OpCode::Stelem_Ref);
    let has_ldelem_ref = instrs.iter().any(|i| i.opcode == OpCode::Ldelem_Ref);
    let ldelem_u1 = instrs
        .iter()
        .filter(|i| i.opcode == OpCode::Ldelem_U1)
        .count();
    let has_ldnull = instrs.iter().any(|i| i.opcode == OpCode::Ldnull);

    // Reflection anchors (unstrippable BCL).
    for i in instrs {
        let Some(callee) = i.callee() else {
            continue;
        };
        if let Some(wk) = callee.well_known_method() {
            match wk {
                WellKnownMethod::FieldInfo(FieldInfoMethod::GetValue) => {
                    return Some(Helper::FieldGet {
                        is_static: has_ldnull,
                    })
                }
                WellKnownMethod::FieldInfo(FieldInfoMethod::SetValue) => {
                    return Some(Helper::FieldSet {
                        is_static: has_ldnull,
                    })
                }
                // Either overload: the `BindingFlags`-carrying ones pass
                // `DoNotWrapExceptions`.
                WellKnownMethod::MethodBase(
                    MethodBaseMethod::Invoke | MethodBaseMethod::InvokeWithBinder,
                )
                | WellKnownMethod::ConstructorInfo(
                    ConstructorInfoMethod::Invoke | ConstructorInfoMethod::InvokeWithBinder,
                ) => return Some(Helper::Invoke),
                _ => {}
            }
        }
        // `MethodInfo` declares no `Invoke` of its own, but a reference may
        // still name it as the declaring type.
        if callee.name_is("Invoke")
            && callee.declaring_type().and_then(|t| t.well_known())
                == Some(SystemReflectionType::MethodInfo.into())
        {
            return Some(Helper::Invoke);
        }
    }

    // A byte reader: assembles `ldelem.u1`s out of the static `Code` blob.
    if ldelem_u1 > 0 && loads_static_array(instrs, ElemKind::Byte) {
        return Some(Helper::Reader(ldelem_u1 as u8));
    }

    // An ALU helper: `isinst` type dispatch applying a characteristic CIL op.
    if has_isinst {
        if let Some(op) = extract_alu_op(instrs) {
            return Some(Helper::Alu(op));
        }
        // `isinst` but no characteristic op: a popped-boolean condition.
        if returns_zero_one(instrs) {
            return Some(Helper::PopBool);
        }
    }

    // Loads a string from the static `string[]` table.
    if has_ldelem_ref && loads_static_array(instrs, ElemKind::Str) {
        return Some(Helper::LoadStr);
    }

    // Operand-stack push: `stelem.ref` into the `object[]` stack.
    if has_stelem_ref && loads_operand_stack(md, instrs) {
        return Some(match boxed_prim(instrs) {
            Some(p) => Helper::PushBoxed(p),
            None => Helper::Push,
        });
    }

    // Operand-stack pop: `ldelem.ref` out of the `object[]` stack.
    if has_ldelem_ref && loads_operand_stack(md, instrs) {
        let unboxes = instrs.iter().any(|i| i.opcode == OpCode::Unbox_Any);
        return Some(if unboxes { Helper::PopI4 } else { Helper::Pop });
    }

    Some(Helper::Other)
}

/// Extracts an ALU helper's characteristic op by an ordered scan of its
/// comparison/arithmetic/convert opcodes, treating a `ldc.i4.0; ceq` pair as a
/// negation marker (not a real compare). A uniform op is [`AluOp::Op`]; a negated
/// compare yields [`AluOp::NegCmp`]`(int_op, float_op)` — the paths emit in a
/// fixed Int, Long, Double, Single order, so the first retained op is the integer
/// op and the last is the float op.
fn extract_alu_op(instrs: &[Instruction]) -> Option<AluOp> {
    let mut ops: Vec<OpCode> = Vec::new();
    let mut negated = false;
    for (k, i) in instrs.iter().enumerate() {
        if i.opcode == OpCode::Ceq && k > 0 && is_i4(&instrs[k - 1], 0) {
            negated = true; // the `== 0` of a negated compare, not a real op
            continue;
        }
        if is_characteristic_op(i.opcode) {
            ops.push(i.opcode);
        }
    }
    if ops.is_empty() {
        return None;
    }
    if negated {
        Some(AluOp::NegCmp(ops[0], *ops.last().unwrap()))
    } else {
        // A real ALU helper applies the same op on every path.
        ops.iter()
            .all(|o| *o == ops[0])
            .then_some(AluOp::Op(ops[0]))
    }
}

/// Whether `op` is one of the arithmetic / bitwise / shift / compare / convert
/// opcodes an ALU helper applies as its characteristic operation.
fn is_characteristic_op(op: OpCode) -> bool {
    matches!(
        op,
        OpCode::Add
            | OpCode::Sub
            | OpCode::Mul
            | OpCode::Div
            | OpCode::Div_Un
            | OpCode::Rem
            | OpCode::Rem_Un
            | OpCode::And
            | OpCode::Or
            | OpCode::Xor
            | OpCode::Shl
            | OpCode::Shr
            | OpCode::Shr_Un
            | OpCode::Neg
            | OpCode::Not
            | OpCode::Conv_I4
            | OpCode::Conv_I8
            | OpCode::Conv_U4
            | OpCode::Conv_U8
            | OpCode::Conv_U1
            | OpCode::Conv_U2
            | OpCode::Conv_R4
            | OpCode::Conv_R8
            | OpCode::Conv_R_Un
            | OpCode::Ceq
            | OpCode::Cgt
            | OpCode::Cgt_Un
            | OpCode::Clt
            | OpCode::Clt_Un
    )
}

/// Whether a helper body returns only the literals 0 and 1 (a boolean reducer —
/// the popped-condition helper).
fn returns_zero_one(instrs: &[Instruction]) -> bool {
    instrs.iter().any(|i| is_i4(i, 0)) && instrs.iter().any(|i| is_i4(i, 1))
}

/// The primitive type a `box` in the body targets, if it is a VM constant width
/// (`Int32`/`Int64`/`Single`/`Double`).
fn boxed_prim(instrs: &[Instruction]) -> Option<SystemType> {
    instrs.iter().find_map(|i| {
        if i.opcode != OpCode::Box {
            return None;
        }
        let Operand::Token(t) = &i.operand else {
            return None;
        };
        match t.as_type()?.well_known()? {
            WellKnown::System(
                p @ (SystemType::Int32
                | SystemType::Int64
                | SystemType::Single
                | SystemType::Double),
            ) => Some(p),
            _ => None,
        }
    })
}

/// Whether the body loads a static array field whose element type classifies as
/// `kind` (e.g. `byte[]` for the code blob, `string[]` for the string table).
fn loads_static_array(instrs: &[Instruction], kind: ElemKind) -> bool {
    instrs
        .iter()
        .any(|i| static_array_elem(i).is_some_and(|k| k == kind))
}

/// Whether the helper `md` loads the operand stack: a static `object[]` field,
/// or an `object[]` parameter.
fn loads_operand_stack(md: &Method, instrs: &[Instruction]) -> bool {
    instrs.iter().any(|insn| {
        let parameter = loaded_arg(insn).and_then(|arg| md.signature.params.get(arg as usize));
        static_object_array(insn) || parameter.is_some_and(is_object_array)
    })
}

/// Whether `ty` is `object[]`.
fn is_object_array(ty: &TypeSig) -> bool {
    matches!(ty, TypeSig::SzArray(elem) if sig_is_object(elem))
}

/// The [`ElemKind`] of the static array field an `ldsfld` loads, if any.
fn static_array_elem(insn: &Instruction) -> Option<ElemKind> {
    let MemberToken::Field(f) = sfld_field(insn)? else {
        return None;
    };
    let fd = f.get();
    let TypeSig::SzArray(elem) = &fd.signature.ty else {
        return None;
    };
    Some(classify_elem(elem))
}

/// Whether an `ldsfld` loads a static `object[]` field.
fn static_object_array(insn: &Instruction) -> bool {
    let Some(MemberToken::Field(f)) = sfld_field(insn) else {
        return false;
    };
    is_object_array(&f.get().signature.ty)
}

/// The field token of an `ldsfld`, if `insn` is one.
fn sfld_field(insn: &Instruction) -> Option<&MemberToken> {
    if insn.opcode != OpCode::Ldsfld {
        return None;
    }
    match &insn.operand {
        Operand::Token(t) => Some(t),
        _ => None,
    }
}

/// Decodes a whole bytecode stream using the **recovered** opcode model: each
/// tag byte is mapped back through the per-build permutation to a canonical
/// index, then to the handler [`Semantic`] recovered for that index, which drives
/// the operand read. This replaces the hardcoded canonical→semantics assumption —
/// a VM that numbers its opcodes differently decodes correctly as long as its
/// handlers were recognized.
pub(crate) fn decode_all(
    bytes: &[u8],
    perm: &TagPermutation,
    cipher: &OperandCipher,
    model: &RecoveredModel,
) -> std::result::Result<Vec<(u32, VmInstr)>, IsaError> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < bytes.len() {
        let at = pos as u32;
        let tag = read_u8(bytes, &mut pos)?;
        let canonical = perm.canonical(tag).ok_or(IsaError::BadTag(tag))?;
        let semantic = model
            .semantics
            .get(canonical as usize)
            .copied()
            .ok_or(IsaError::BadTag(tag))?;
        out.push((at, decode_instr(semantic, bytes, &mut pos, cipher)?));
    }
    Ok(out)
}

/// Reads one instruction's operands per its recovered [`Semantic`] and builds the
/// [`VmInstr`]. The operand layout follows from the semantic: load-constants read
/// an immediate, slot/field/string ops a `u16` table index, branches a `u32`
/// target, `switch` a count+table, `call` a `u16`+two raw bytes; everything else
/// is operand-free. Each ciphered field is un-XORed through `cipher`.
fn decode_instr(
    sem: Semantic,
    bytes: &[u8],
    pos: &mut usize,
    cipher: &OperandCipher,
) -> std::result::Result<VmInstr, IsaError> {
    use Semantic as S;
    let u16 = |p: &mut usize| Ok::<u16, IsaError>(cipher.u16(read_u16(bytes, p)?));
    let u32t = |p: &mut usize| Ok::<u32, IsaError>(cipher.u32(read_u32(bytes, p)?));
    Ok(match sem {
        S::Nop => VmInstr::Nop,
        S::Pop => VmInstr::Pop,
        S::Dup => VmInstr::Dup,
        S::LdNull => VmInstr::LdNull,
        S::LdcI4 => VmInstr::LdcI4(cipher.i32(read_i32(bytes, pos)?)),
        S::LdcI8 => VmInstr::LdcI8(cipher.i64(read_i64(bytes, pos)?)),
        S::LdcR4 => VmInstr::LdcR4(f32::from_bits(cipher.i32(read_i32(bytes, pos)?) as u32)),
        S::LdcR8 => VmInstr::LdcR8(f64::from_bits(cipher.i64(read_i64(bytes, pos)?) as u64)),
        S::Ldarg => VmInstr::Ldarg(u16(pos)?),
        S::Starg => VmInstr::Starg(u16(pos)?),
        S::Ldloc => VmInstr::Ldloc(u16(pos)?),
        S::Stloc => VmInstr::Stloc(u16(pos)?),
        S::Add => VmInstr::Add,
        S::Sub => VmInstr::Sub,
        S::Mul => VmInstr::Mul,
        S::Div => VmInstr::Div,
        S::DivUn => VmInstr::DivUn,
        S::Rem => VmInstr::Rem,
        S::RemUn => VmInstr::RemUn,
        S::And => VmInstr::And,
        S::Or => VmInstr::Or,
        S::Xor => VmInstr::Xor,
        S::Shl => VmInstr::Shl,
        S::Shr => VmInstr::Shr,
        S::ShrUn => VmInstr::ShrUn,
        S::Neg => VmInstr::Neg,
        S::Not => VmInstr::Not,
        S::ConvI4 => VmInstr::ConvI4,
        S::ConvI8 => VmInstr::ConvI8,
        S::ConvU4 => VmInstr::ConvU4,
        S::ConvU8 => VmInstr::ConvU8,
        S::ConvU1 => VmInstr::ConvU1,
        S::ConvU2 => VmInstr::ConvU2,
        S::ConvR4 => VmInstr::ConvR4,
        S::ConvR8 => VmInstr::ConvR8,
        S::ConvRUn => VmInstr::ConvRUn,
        S::Ceq => VmInstr::Ceq,
        S::Cgt => VmInstr::Cgt,
        S::CgtUn => VmInstr::CgtUn,
        S::Clt => VmInstr::Clt,
        S::CltUn => VmInstr::CltUn,
        S::Br => VmInstr::Br(u32t(pos)?),
        S::Brtrue => VmInstr::Brtrue(u32t(pos)?),
        S::Brfalse => VmInstr::Brfalse(u32t(pos)?),
        S::Beq => VmInstr::Beq(u32t(pos)?),
        S::BneUn => VmInstr::BneUn(u32t(pos)?),
        S::Bge => VmInstr::Bge(u32t(pos)?),
        S::BgeUn => VmInstr::BgeUn(u32t(pos)?),
        S::Bgt => VmInstr::Bgt(u32t(pos)?),
        S::BgtUn => VmInstr::BgtUn(u32t(pos)?),
        S::Ble => VmInstr::Ble(u32t(pos)?),
        S::BleUn => VmInstr::BleUn(u32t(pos)?),
        S::Blt => VmInstr::Blt(u32t(pos)?),
        S::BltUn => VmInstr::BltUn(u32t(pos)?),
        S::Switch => {
            let count = u32t(pos)? as usize;
            // A deciphered count that can't fit in the remaining bytes is a
            // mis-recovered key; fail closed before trusting it for allocation.
            if count > bytes.len().saturating_sub(*pos) / 4 {
                return Err(IsaError::Truncated);
            }
            let mut targets = Vec::with_capacity(count);
            for _ in 0..count {
                targets.push(u32t(pos)?);
            }
            VmInstr::Switch(targets)
        }
        S::Call => {
            let method = u16(pos)?;
            // argc/flags are raw bytes (not operand-ciphered).
            let argc = read_u8(bytes, pos)?;
            let flags = read_u8(bytes, pos)?;
            VmInstr::Call {
                method,
                argc,
                flags,
            }
        }
        S::Ldfld => VmInstr::Ldfld(u16(pos)?),
        S::Ldsfld => VmInstr::Ldsfld(u16(pos)?),
        S::Stsfld => VmInstr::Stsfld(u16(pos)?),
        S::Stfld => VmInstr::Stfld(u16(pos)?),
        S::Ldstr => VmInstr::Ldstr(u16(pos)?),
        S::Ret => VmInstr::Ret,
        // Never reached: the devirtualizer gates on `is_complete`, so an unknown
        // handler leaves the whole VM virtualized before decode runs.
        S::Unknown => return Err(IsaError::Truncated),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use hao::prelude::well_known::SystemType;
    use hao::prelude::*;
    use hao_obf::protections::vm::Vm;
    use hao_obf::Obfuscator;

    /// A minimal module with one virtualizable static `int(int,int)`, run through
    /// hao-obf's VM protection. The emitted interpreter carries the full 62-handler
    /// dispatch regardless of how little the program uses, so one method suffices.
    fn obfuscated() -> Module {
        let mut m = Module::new("VmModelApp", ModuleKind::Console, TargetRuntime::NetCore(9));
        let object = m.corlib_type(SystemType::Object).unwrap();
        let program = m.add_type(TypeDef::new(
            TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
            "",
            "Program",
            Some(object),
        ));
        program.add_method(
            Method::public_static(
                "Add",
                MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32, TypeSig::INT32]),
            )
            .with_body(Emitter::build(|e| {
                e.ldarg(0).ldarg(1).op(OpCode::Add).ret();
            })),
        );
        Obfuscator::new()
            .with_seed(7)
            .add_protection(Vm::new())
            .obfuscate(&mut m)
            .unwrap();
        m
    }

    /// The ISA hao-obf's interpreter implements, in canonical dispatch order. This
    /// is the shadow oracle: the recovered model must reproduce it exactly, proving
    /// the semantics are recovered by analysis rather than assumed.
    fn expected() -> Vec<Semantic> {
        use Semantic::*;
        vec![
            Nop, Pop, Dup, LdNull, LdcI4, Ldarg, Starg, Ldloc, Stloc, // 0..8
            Add, Sub, Mul, Div, DivUn, Rem, RemUn, And, Or, Xor, Shl, Shr, ShrUn, // 9..21
            Neg, Not, // 22..23
            Ceq, Cgt, CgtUn, Clt, CltUn, // 24..28
            Br, Brtrue, Brfalse, // 29..31
            Beq, BneUn, Bge, BgeUn, Bgt, BgtUn, Ble, BleUn, Blt, BltUn, // 32..41
            Switch, Ret, Call, Ldfld, Ldstr, Ldsfld, Stsfld, LdcI8, // 42..49
            ConvI4, ConvI8, ConvU4, ConvU8, ConvU1, ConvU2, // 50..55
            Stfld, LdcR4, LdcR8, ConvR4, ConvR8, ConvRUn, // 56..61
        ]
    }

    #[test]
    fn recovered_semantics_match_the_expected_isa() {
        let m = obfuscated();
        let haovm = crate::engine::vm::find_haovm(&m).expect("interpreter present");
        let model = recover_model(&haovm).expect("dispatch recovered");
        assert_eq!(
            model.semantics,
            expected(),
            "recovered ISA must match hao-obf's dispatch exactly"
        );
        assert_eq!(model.header_len, 4, "two u16 array sizes");
    }
}
