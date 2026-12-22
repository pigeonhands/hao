use std::borrow::Cow;

use super::{macros::widen_short_branches, reader::*, stack::compute_max_stack, *};
use crate::dotnet::signature::{MethodSig, TypeSig};
use crate::error::{HaoError, Result};

pub(crate) trait BodyEncoder {
    fn member_token(&mut self, token: &MemberToken) -> Result<u32>;
    fn user_string(&mut self, value: &str) -> Result<u32>;
    /// Interns a literal given as raw UTF-16 code units (which need not be
    /// valid UTF-16).
    fn user_string_utf16(&mut self, units: &[u16]) -> Result<u32>;
    fn method_sig_token(&mut self, sig: &MethodSig) -> Result<u32>;
    fn locals_token(&mut self, locals: &[TypeSig]) -> Result<u32>;
}

/// The body's instructions in the final form they are emitted in (short/long
/// branches and variable/`ldc` forms resolved) together with
/// [`instruction_offsets`] over that form: `offsets[i]` is the IL byte offset of
/// instruction `i`, and `offsets[len]` is the code size.
///
/// This is the single source of truth for IL offsets, shared by [`encode_body`]
/// and the Portable-PDB writer, so sequence points and scopes resolve to exactly
/// the offsets the emitted code uses. `fix_operand_forms` never adds or removes
/// instructions, so an index into `body.instructions` is also an index here.
pub(crate) fn fixed_body(body: &MethodBody) -> Result<(Cow<'_, [Instruction]>, Vec<u32>)> {
    fix_operand_forms(&body.instructions)
}

/// The IL byte offset of each instruction in `body` (and the code size as the
/// final element), as the written body will use them. Lets the Portable-PDB
/// writer turn instruction-indexed sequence points and scopes into IL offsets
/// that match the emitted code exactly.
pub(crate) fn body_il_offsets(body: &MethodBody) -> Result<Vec<u32>> {
    Ok(fixed_body(body)?.1)
}

/// Encodes a method body including its header and exception clauses.
/// `returns_value` is used for the `ret` stack effect when computing max stack.
pub(crate) fn encode_body(
    body: &MethodBody,
    returns_value: bool,
    encoder: &mut impl BodyEncoder,
) -> Result<Vec<u8>> {
    let (instructions, offsets) = fixed_body(body)?;
    let code_size = *offsets.last().unwrap() as usize;
    let offset_of = |label: Label| -> Result<u32> {
        offsets
            .get(label.0)
            .copied()
            .ok_or(HaoError::WriteError(format!(
                "label {} is out of range",
                label.0
            )))
    };

    let mut code = Vec::with_capacity(code_size);
    for (index, instruction) in instructions.iter().enumerate() {
        let opcode = instruction.opcode;
        if opcode.is_two_byte() {
            code.push(0xFE);
        }
        code.push(opcode.value() as u8);
        let next = offsets[index + 1] as i64;

        match (opcode.operand_type(), &instruction.operand) {
            (OperandType::None, Operand::None) => {}
            (OperandType::ShortI, Operand::Int32(v)) => code.push(*v as u8),
            (OperandType::I, Operand::Int32(v)) => code.extend_from_slice(&v.to_le_bytes()),
            (OperandType::I8, Operand::Int64(v)) => code.extend_from_slice(&v.to_le_bytes()),
            (OperandType::ShortR, Operand::Float32(v)) => code.extend_from_slice(&v.to_le_bytes()),
            (OperandType::R, Operand::Float64(v)) => code.extend_from_slice(&v.to_le_bytes()),
            (OperandType::ShortBranch, Operand::Target(t)) => {
                code.push((offset_of(*t)? as i64 - next) as i8 as u8)
            }
            (OperandType::Branch, Operand::Target(t)) => {
                code.extend_from_slice(&((offset_of(*t)? as i64 - next) as i32).to_le_bytes())
            }
            (OperandType::Switch, Operand::Switch(targets)) => {
                code.extend_from_slice(&(targets.len() as u32).to_le_bytes());
                for t in targets {
                    code.extend_from_slice(&((offset_of(*t)? as i64 - next) as i32).to_le_bytes());
                }
            }
            (OperandType::ShortVar, Operand::Local(i) | Operand::Arg(i)) => code.push(*i as u8),
            (OperandType::Var, Operand::Local(i) | Operand::Arg(i)) => {
                code.extend_from_slice(&i.to_le_bytes())
            }
            (
                OperandType::Method | OperandType::Field | OperandType::Type | OperandType::Tok,
                Operand::Token(token),
            ) => code.extend_from_slice(&encoder.member_token(token)?.to_le_bytes()),
            (OperandType::String, Operand::String(s)) => {
                code.extend_from_slice(&encoder.user_string(s)?.to_le_bytes())
            }
            (OperandType::String, Operand::RawString(units)) => {
                code.extend_from_slice(&encoder.user_string_utf16(units)?.to_le_bytes())
            }
            (OperandType::Sig, Operand::Sig(sig)) => {
                code.extend_from_slice(&encoder.method_sig_token(sig)?.to_le_bytes())
            }
            (_, operand) => {
                return Err(HaoError::WriteError(format!(
                    "invalid operand {:?} for {}",
                    operand, opcode
                )))
            }
        }
    }
    debug_assert_eq!(code.len(), code_size);

    let max_stack = compute_max_stack(&instructions, &body.exception_handlers, returns_value)?
        .max(body.max_stack);

    let mut out = Vec::new();
    let tiny = code_size < 64
        && max_stack <= 8
        && body.locals.is_empty()
        && body.exception_handlers.is_empty()
        && !body.init_locals;

    if tiny {
        out.push(((code_size as u8) << 2) | TINY_FORMAT);
        out.extend_from_slice(&code);
        return Ok(out);
    }

    let locals_token = if body.locals.is_empty() {
        0
    } else {
        encoder.locals_token(&body.locals)?
    };
    let mut flags = FAT_FORMAT | (3 << 12);
    if body.init_locals {
        flags |= INIT_LOCALS;
    }
    if !body.exception_handlers.is_empty() {
        flags |= MORE_SECTS;
    }
    out.extend_from_slice(&flags.to_le_bytes());
    out.extend_from_slice(&max_stack.to_le_bytes());
    out.extend_from_slice(&(code_size as u32).to_le_bytes());
    out.extend_from_slice(&locals_token.to_le_bytes());
    out.extend_from_slice(&code);

    if !body.exception_handlers.is_empty() {
        while out.len() % 4 != 0 {
            out.push(0);
        }
        write_exception_handlers(&mut out, &body.exception_handlers, &offset_of, encoder)?;
    }
    Ok(out)
}

struct Clause {
    flags: u32,
    try_offset: u32,
    try_length: u32,
    handler_offset: u32,
    handler_length: u32,
    class_or_filter: u32,
}

fn write_exception_handlers(
    out: &mut Vec<u8>,
    handlers: &[ExceptionHandler],
    offset_of: &impl Fn(Label) -> Result<u32>,
    encoder: &mut impl BodyEncoder,
) -> Result<()> {
    let clauses = handlers
        .iter()
        .map(|h| {
            let (flags, class_or_filter) = match &h.kind {
                HandlerKind::Catch(ty) => (0, encoder.member_token(&ty.clone().into())?),
                HandlerKind::Filter(start) => (1, offset_of(*start)?),
                HandlerKind::Finally => (2, 0),
                HandlerKind::Fault => (4, 0),
            };
            let try_offset = offset_of(h.try_start)?;
            let handler_offset = offset_of(h.handler_start)?;
            let region = |end: Label, start: u32, what: &str| {
                offset_of(end)?.checked_sub(start).ok_or_else(|| {
                    HaoError::WriteError(format!(
                        "exception handler {what} ends (offset {}) before it starts (offset {start})",
                        offset_of(end).unwrap_or(0),
                    ))
                })
            };
            Ok(Clause {
                flags,
                try_offset,
                try_length: region(h.try_end, try_offset, "try block")?,
                handler_offset,
                handler_length: region(h.handler_end, handler_offset, "handler")?,
                class_or_filter,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let clauses = inner_clauses_first(clauses);

    let small = clauses.len() * 12 + 4 <= 0xFF
        && clauses.iter().all(|c| {
            c.try_offset <= 0xFFFF
                && c.handler_offset <= 0xFFFF
                && c.try_length <= 0xFF
                && c.handler_length <= 0xFF
        });

    if small {
        out.push(SECT_EH_TABLE);
        out.push((clauses.len() * 12 + 4) as u8);
        out.extend_from_slice(&[0, 0]);
        for c in clauses {
            out.extend_from_slice(&(c.flags as u16).to_le_bytes());
            out.extend_from_slice(&(c.try_offset as u16).to_le_bytes());
            out.push(c.try_length as u8);
            out.extend_from_slice(&(c.handler_offset as u16).to_le_bytes());
            out.push(c.handler_length as u8);
            out.extend_from_slice(&c.class_or_filter.to_le_bytes());
        }
    } else {
        let size = fat_eh_section_size(clauses.len())?;
        out.push(SECT_EH_TABLE | SECT_FAT_FORMAT);
        out.extend_from_slice(&size.to_le_bytes()[..3]);
        for c in clauses {
            for v in [
                c.flags,
                c.try_offset,
                c.try_length,
                c.handler_offset,
                c.handler_length,
                c.class_or_filter,
            ] {
                out.extend_from_slice(&v.to_le_bytes());
            }
        }
    }
    Ok(())
}

/// Orders `clauses` so a clause nested in another's protected block or
/// handler comes before it, as the runtime requires. Clauses at the same depth
/// (such as several `catch`es of one `try`) keep their order.
fn inner_clauses_first(clauses: Vec<Clause>) -> Vec<Clause> {
    let depths = nesting_depths(&clauses);
    let mut ordered: Vec<(usize, Clause)> = depths.into_iter().zip(clauses).collect();
    ordered.sort_by_key(|(depth, _)| std::cmp::Reverse(*depth));
    ordered.into_iter().map(|(_, clause)| clause).collect()
}

/// For each clause, how many protected blocks and handlers (of any clause)
/// strictly enclose its protected block.
///
/// A block `(start, end)` encloses `(a, b)` when `start <= a`, `b <= end` and
/// the two differ. The blocks are visited by ascending start while a Fenwick
/// tree counts the ends seen so far, so each clause's count is the number of
/// earlier-starting blocks ending at or after its own end.
fn nesting_depths(clauses: &[Clause]) -> Vec<usize> {
    let try_block = |clause: &Clause| {
        (
            clause.try_offset,
            clause.try_offset.saturating_add(clause.try_length),
        )
    };
    let handler = |clause: &Clause| {
        (
            clause.handler_offset,
            clause.handler_offset.saturating_add(clause.handler_length),
        )
    };
    let mut enclosing: Vec<(u32, u32)> = clauses
        .iter()
        .flat_map(|clause| [try_block(clause), handler(clause)])
        .collect();
    enclosing.sort_unstable();
    let mut ends: Vec<u32> = enclosing.iter().map(|&(_, end)| end).collect();
    ends.sort_unstable();
    ends.dedup();
    let rank = |end: u32| ends.partition_point(|&e| e < end);

    // Clause indices by ascending protected-block start.
    let mut by_start: Vec<usize> = (0..clauses.len()).collect();
    by_start.sort_by_key(|&index| try_block(&clauses[index]).0);

    // `ends_seen[i]` (as a Fenwick tree) counts inserted blocks whose end has
    // rank `i`.
    let mut ends_seen = vec![0usize; ends.len() + 1];
    let mut inserted = 0;
    let mut depths = vec![0; clauses.len()];
    let mut next_enclosing = 0;
    for index in by_start {
        let (start, end) = try_block(&clauses[index]);
        while enclosing
            .get(next_enclosing)
            .is_some_and(|&(other_start, _)| other_start <= start)
        {
            let mut slot = rank(enclosing[next_enclosing].1) + 1;
            while slot < ends_seen.len() {
                ends_seen[slot] += 1;
                slot += slot.isolate_lowest_one();
            }
            inserted += 1;
            next_enclosing += 1;
        }
        // Inserted blocks ending before `end` don't reach it.
        let mut ending_before = 0;
        let mut slot = rank(end);
        while slot > 0 {
            ending_before += ends_seen[slot];
            slot -= slot.isolate_lowest_one();
        }
        // The rest enclose the block, except those equal to it.
        let first_equal = enclosing.partition_point(|&block| block < (start, end));
        let equal = enclosing[first_equal..]
            .iter()
            .take_while(|&&block| block == (start, end))
            .count();
        depths[index] = inserted - ending_before - equal;
    }
    depths
}

/// The byte size of a fat exception-handler section holding `clause_count`
/// clauses (each 24 bytes, plus a 4-byte header). The section's `DataSize` is a
/// 3-byte field, so this errors rather than silently truncating a size over
/// `0xFFFFFF`.
fn fat_eh_section_size(clause_count: usize) -> Result<u32> {
    let size = clause_count * 24 + 4;
    if size > 0xFF_FFFF {
        return Err(HaoError::WriteError(format!(
            "fat exception handler section is {size} bytes, over the 0xFFFFFF limit"
        )));
    }
    Ok(size as u32)
}

/// The long form `instruction`'s short-form opcode must be promoted to because
/// its operand no longer fits (a variable index over `0xFF`, or an `ldc.i4.s`
/// value outside `i8`), or `None` when it already fits.
fn promoted_var_or_ldc(instruction: &Instruction) -> Option<OpCode> {
    match (&instruction.operand, instruction.opcode) {
        (Operand::Local(i) | Operand::Arg(i), op)
            if *i > 0xFF && op.operand_type() == OperandType::ShortVar =>
        {
            Some(op.long_form())
        }
        (Operand::Int32(v), OpCode::Ldc_I4_S) if i8::try_from(*v).is_err() => Some(OpCode::Ldc_I4),
        _ => None,
    }
}

/// Whether any short branch's target is too far for its one-byte offset, given
/// `offsets` (the byte offset of each instruction, plus the end).
fn any_short_branch_out_of_range(instructions: &[Instruction], offsets: &[u32]) -> Result<bool> {
    for (index, instruction) in instructions.iter().enumerate() {
        let Operand::Target(target) = instruction.operand else {
            continue;
        };
        if instruction.opcode.operand_type() != OperandType::ShortBranch {
            continue;
        }
        let target = *offsets.get(target.0).ok_or(HaoError::WriteError(format!(
            "label {} is out of range",
            target.0
        )))? as i64;
        if i8::try_from(target - offsets[index + 1] as i64).is_err() {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Promotes short forms whose operands no longer fit (branch offsets, variable
/// indices, `ldc.i4.s` values), returning the instructions with
/// [`instruction_offsets`] over them. The instructions are borrowed unchanged
/// when nothing needs promoting — the common case — and cloned only when a
/// form changes.
fn fix_operand_forms(instructions: &[Instruction]) -> Result<(Cow<'_, [Instruction]>, Vec<u32>)> {
    let needs_var_ldc = instructions
        .iter()
        .any(|i| promoted_var_or_ldc(i).is_some());
    // Variable/`ldc` promotion changes instruction sizes, so branches must be
    // (re)checked after it; when there's none, check them on the slice as-is.
    if !needs_var_ldc {
        let offsets = instruction_offsets(instructions);
        if !any_short_branch_out_of_range(instructions, &offsets)? {
            return Ok((Cow::Borrowed(instructions), offsets));
        }
    }

    let mut instructions = instructions.to_vec();
    for instruction in &mut instructions {
        if let Some(long) = promoted_var_or_ldc(instruction) {
            instruction.opcode = long;
        }
    }

    widen_short_branches(&mut instructions)
        .map_err(|label| HaoError::WriteError(format!("label {label} is out of range")))?;
    let offsets = instruction_offsets(&instructions);
    Ok((Cow::Owned(instructions), offsets))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dotnet::entries::TypeDefOrRef;

    #[test]
    fn fix_operand_forms_borrows_when_nothing_changes() {
        let instructions = vec![Instruction::ldc_i4(0), Instruction::ret()];
        let (fixed, offsets) = fix_operand_forms(&instructions).unwrap();
        assert_eq!(offsets, instruction_offsets(&fixed));
        assert!(matches!(fixed, Cow::Borrowed(_)));
    }

    #[test]
    fn fix_operand_forms_promotes_oversized_variable_index() {
        let instructions = vec![
            Instruction::new(OpCode::Ldloc_S, Operand::Local(300)),
            Instruction::ret(),
        ];
        let (fixed, offsets) = fix_operand_forms(&instructions).unwrap();
        assert_eq!(offsets, instruction_offsets(&fixed));
        assert!(matches!(fixed, Cow::Owned(_)));
        assert_eq!(fixed[0].opcode, OpCode::Ldloc);
    }

    #[test]
    fn fix_operand_forms_widens_a_far_branch() {
        // br.s to a label more than 127 bytes ahead must widen to br.
        let ret_index = 131;
        let mut instructions = vec![Instruction::new(
            OpCode::Br_S,
            Operand::Target(Label(ret_index)),
        )];
        instructions.extend((0..130).map(|_| Instruction::simple(OpCode::Nop)));
        instructions.push(Instruction::ret());
        assert_eq!(instructions.len(), ret_index + 1);

        let (fixed, offsets) = fix_operand_forms(&instructions).unwrap();
        assert_eq!(offsets, instruction_offsets(&fixed));
        assert!(matches!(fixed, Cow::Owned(_)));
        assert_eq!(fixed[0].opcode, OpCode::Br);
    }

    #[test]
    fn call_to_a_modified_void_method_pushes_nothing() {
        use crate::dotnet::entries::{Entry, TypeRef};
        let modifier = TypeDefOrRef::TypeRef(Entry::new(TypeRef {
            name: "IsExternalInit".into(),
            ..Default::default()
        }));
        let init_setter = MethodSig::new_instance(
            TypeSig::Modified {
                required: true,
                modifier,
                ty: Box::new(TypeSig::VOID),
            },
            vec![TypeSig::INT32],
        );
        let calli = Instruction::new(OpCode::Calli, Operand::Sig(Box::new(init_setter)));
        assert_eq!(stack_effect(&calli, false), (3, 0));
    }

    struct NoTokens;
    impl BodyEncoder for NoTokens {
        fn member_token(&mut self, _: &MemberToken) -> Result<u32> {
            Err(HaoError::WriteError("no tokens in test".into()))
        }
        fn user_string(&mut self, _: &str) -> Result<u32> {
            Err(HaoError::WriteError("no tokens in test".into()))
        }
        fn user_string_utf16(&mut self, _: &[u16]) -> Result<u32> {
            Err(HaoError::WriteError("no tokens in test".into()))
        }
        fn method_sig_token(&mut self, _: &MethodSig) -> Result<u32> {
            Err(HaoError::WriteError("no tokens in test".into()))
        }
        fn locals_token(&mut self, _: &[TypeSig]) -> Result<u32> {
            Err(HaoError::WriteError("no tokens in test".into()))
        }
    }

    impl BodyResolver for NoTokens {
        fn member_token(&self, _: u32) -> Result<MemberToken> {
            Err(HaoError::InvalidMethodBody("no tokens in test", 0))
        }
        fn user_string(&self, _: u32) -> Result<Vec<u16>> {
            Err(HaoError::InvalidMethodBody("no tokens in test", 0))
        }
        fn stand_alone_sig(&self, _: u32) -> Result<crate::dotnet::signature::StandAloneSig> {
            Err(HaoError::InvalidMethodBody("no tokens in test", 0))
        }
    }

    #[test]
    fn nested_exception_clauses_are_written_inner_first() {
        let finally = |try_block: (usize, usize), handler: (usize, usize)| ExceptionHandler {
            kind: HandlerKind::Finally,
            try_start: Label(try_block.0),
            try_end: Label(try_block.1),
            handler_start: Label(handler.0),
            handler_end: Label(handler.1),
        };
        // 0..6 try { 1..3 try {} finally 3..4 {} } finally 6..9 { 7..8 try {} finally 8..9 {} }
        let outer = finally((0, 6), (6, 9));
        let inner_try = finally((1, 3), (3, 4));
        let in_handler = finally((7, 8), (8, 9));
        let body = MethodBody {
            instructions: (0..9)
                .map(|_| Instruction::simple(OpCode::Nop))
                .chain([Instruction::ret()])
                .collect(),
            exception_handlers: vec![outer.clone(), inner_try.clone(), in_handler.clone()],
            ..Default::default()
        };
        let bytes = encode_body(&body, false, &mut NoTokens).unwrap();
        let read = BodyReader::new(&bytes, &NoTokens).read().unwrap();
        assert_eq!(read.exception_handlers, vec![inner_try, in_handler, outer]);
    }

    /// The depth each clause is sorted by, counted the direct way.
    fn nesting_depths_by_comparison(clauses: &[Clause]) -> Vec<usize> {
        let encloses = |outer: (u32, u32), inner: (u32, u32)| {
            outer != inner && outer.0 <= inner.0 && inner.1 <= outer.1
        };
        clauses
            .iter()
            .map(|clause| {
                let try_block = (clause.try_offset, clause.try_offset + clause.try_length);
                clauses
                    .iter()
                    .flat_map(|other| {
                        [
                            (other.try_offset, other.try_offset + other.try_length),
                            (
                                other.handler_offset,
                                other.handler_offset + other.handler_length,
                            ),
                        ]
                    })
                    .filter(|&block| encloses(block, try_block))
                    .count()
            })
            .collect()
    }

    #[test]
    fn nesting_depths_count_the_enclosing_blocks() {
        let clause = |try_block: (u32, u32), handler: (u32, u32)| Clause {
            flags: 2,
            try_offset: try_block.0,
            try_length: try_block.1 - try_block.0,
            handler_offset: handler.0,
            handler_length: handler.1 - handler.0,
            class_or_filter: 0,
        };
        // Two catches of one try, a try nested in the first catch, one nested
        // in that, an unrelated region, and a region enclosing everything.
        let clauses = vec![
            clause((0, 10), (10, 30)),
            clause((0, 10), (30, 40)),
            clause((12, 20), (20, 25)),
            clause((13, 15), (15, 18)),
            clause((50, 60), (60, 70)),
            clause((0, 80), (80, 90)),
            clause((2, 4), (4, 6)),
        ];
        assert_eq!(nesting_depths(&clauses), [1, 1, 2, 3, 1, 0, 3]);
        assert_eq!(
            nesting_depths(&clauses),
            nesting_depths_by_comparison(&clauses)
        );

        // Every region of a deterministic pseudo-random layout agrees too.
        let mut state = 0x2545_F491u32;
        let mut next = |bound: u32| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state % bound
        };
        let random: Vec<Clause> = (0..200)
            .map(|_| {
                let start = next(400);
                let length = 1 + next(40);
                let handler_start = next(400);
                let handler_length = 1 + next(40);
                clause(
                    (start, start + length),
                    (handler_start, handler_start + handler_length),
                )
            })
            .collect();
        assert_eq!(
            nesting_depths(&random),
            nesting_depths_by_comparison(&random)
        );
    }

    #[test]
    fn fat_eh_section_size_errors_past_the_3_byte_limit() {
        // 699050 clauses -> 16_777_204 bytes, the largest that still fits 0xFFFFFF.
        assert_eq!(fat_eh_section_size(699_050).unwrap(), 0x00FF_FFF4);
        // One more clause overflows the 3-byte DataSize field: error, not truncate.
        assert!(fat_eh_section_size(699_051).is_err());
    }
}
