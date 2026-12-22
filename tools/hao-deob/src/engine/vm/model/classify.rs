//! Classifying one dispatch case by the shape of its handler.

use super::helpers::*;
use super::*;
use crate::engine::vm::{loaded_arg, loaded_local};
use crate::prelude::*;
use hao::dotnet::entries::{Entry, TypeDef};
use hao::prelude::well_known::SystemType;

/// A resolved interpreter helper, identified by the **shape** of its body (never
/// its name): enough to classify the case that calls it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Helper {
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
pub(super) enum AluOp {
    Op(OpCode),
    NegCmp(OpCode, OpCode),
}

/// Classifies one handler case into its [`Semantic`].
pub(super) fn classify_case(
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
pub(super) fn alu_semantic(op: AluOp) -> Semantic {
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
pub(super) fn compare_semantic(op: AluOp) -> Semantic {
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
pub(super) fn branch_compare(op: AluOp, true_reads: Option<bool>) -> Semantic {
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
pub(super) fn slot_semantic(
    instrs: &[&Instruction],
    calls: &[Helper],
    slots: SlotLocals,
) -> Option<Semantic> {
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
pub(super) fn branch_true_reads(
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
pub(super) fn block_reads_i4(blocks: &Blocks, id: BlockId, haovm: &Entry<TypeDef>) -> bool {
    blocks[id]
        .instructions
        .iter()
        .any(|i| helper_of(i, haovm) == Some(Helper::Reader(4)))
}

/// Whether `op` is a conditional branch (`brtrue`/`brfalse`, long or short).
pub(super) fn is_cond_branch(op: OpCode) -> bool {
    matches!(
        op,
        OpCode::Brtrue | OpCode::Brtrue_S | OpCode::Brfalse | OpCode::Brfalse_S
    )
}

/// Whether a conditional branch takes its `targets[0]` edge when the condition is
/// non-zero (`brtrue`) rather than zero (`brfalse`).
pub(super) fn branches_when_true(op: OpCode) -> bool {
    matches!(op, OpCode::Brtrue | OpCode::Brtrue_S)
}
