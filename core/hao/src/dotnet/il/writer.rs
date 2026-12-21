use std::borrow::Cow;

use super::{reader::*, *};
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
    let instructions = fix_operand_forms(&body.instructions)?;
    let offsets = instruction_offsets(&instructions);
    Ok((instructions, offsets))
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
    let contains = |outer: (u32, u32), inner: (u32, u32)| {
        outer != inner && outer.0 <= inner.0 && inner.1 <= outer.1
    };
    let depth = |clause: &Clause| {
        let try_block = (clause.try_offset, clause.try_offset + clause.try_length);
        clauses
            .iter()
            .filter(|other| {
                let other_try = (other.try_offset, other.try_offset + other.try_length);
                let other_handler = (
                    other.handler_offset,
                    other.handler_offset + other.handler_length,
                );
                contains(other_try, try_block) || contains(other_handler, try_block)
            })
            .count()
    };
    let depths: Vec<usize> = clauses.iter().map(depth).collect();
    let mut ordered: Vec<(usize, Clause)> = depths.into_iter().zip(clauses).collect();
    ordered.sort_by_key(|(depth, _)| std::cmp::Reverse(*depth));
    ordered.into_iter().map(|(_, clause)| clause).collect()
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

fn long_var_form(opcode: OpCode) -> Option<OpCode> {
    Some(match opcode {
        OpCode::Ldarg_S => OpCode::Ldarg,
        OpCode::Ldarga_S => OpCode::Ldarga,
        OpCode::Starg_S => OpCode::Starg,
        OpCode::Ldloc_S => OpCode::Ldloc,
        OpCode::Ldloca_S => OpCode::Ldloca,
        OpCode::Stloc_S => OpCode::Stloc,
        _ => return None,
    })
}

/// The long form `instruction`'s short-form opcode must be promoted to because
/// its operand no longer fits (a variable index over `0xFF`, or an `ldc.i4.s`
/// value outside `i8`), or `None` when it already fits.
fn promoted_var_or_ldc(instruction: &Instruction) -> Option<OpCode> {
    match (&instruction.operand, instruction.opcode) {
        (Operand::Local(i) | Operand::Arg(i), op) if *i > 0xFF => long_var_form(op),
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
        if instruction.opcode.long_branch().is_none() {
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
/// indices, `ldc.i4.s` values). Returns the instructions borrowed unchanged when
/// nothing needs promoting — the common case — cloning only when a form changes.
fn fix_operand_forms(instructions: &[Instruction]) -> Result<Cow<'_, [Instruction]>> {
    let needs_var_ldc = instructions
        .iter()
        .any(|i| promoted_var_or_ldc(i).is_some());
    // Variable/`ldc` promotion changes instruction sizes, so branches must be
    // (re)checked after it; when there's none, check them on the slice as-is.
    if !needs_var_ldc
        && !any_short_branch_out_of_range(instructions, &instruction_offsets(instructions))?
    {
        return Ok(Cow::Borrowed(instructions));
    }

    let mut instructions = instructions.to_vec();
    for instruction in &mut instructions {
        if let Some(long) = promoted_var_or_ldc(instruction) {
            instruction.opcode = long;
        }
    }

    loop {
        let offsets = instruction_offsets(&instructions);
        let mut changed = false;
        for (index, instruction) in instructions.iter_mut().enumerate() {
            let Operand::Target(target) = instruction.operand else {
                continue;
            };
            let Some(long) = instruction.opcode.long_branch() else {
                continue;
            };
            let target = *offsets.get(target.0).ok_or(HaoError::WriteError(format!(
                "label {} is out of range",
                target.0
            )))? as i64;
            let delta = target - offsets[index + 1] as i64;
            if i8::try_from(delta).is_err() {
                instruction.opcode = long;
                changed = true;
            }
        }
        if !changed {
            return Ok(Cow::Owned(instructions));
        }
    }
}

/// How many values `instruction` pops and pushes; `ret` pops one when `returns_value`.
pub(crate) fn stack_effect(instruction: &Instruction, returns_value: bool) -> (i32, i32) {
    let effect = |sig: Option<&MethodSig>| stack_effect_with(instruction, sig, returns_value);
    // The signature is read in place: a token's from its entry, `calli`'s
    // from the operand.
    match &instruction.operand {
        Operand::Token(t) => t
            .with_method_sig(|sig| effect(Some(sig)))
            .unwrap_or_else(|| effect(None)),
        Operand::Sig(sig) => effect(Some(sig)),
        _ => effect(None),
    }
}

/// [`stack_effect`] given the instruction's method signature, if it has one.
fn stack_effect_with(
    instruction: &Instruction,
    sig: Option<&MethodSig>,
    returns_value: bool,
) -> (i32, i32) {
    let behaviour = instruction.opcode.stack_behaviour();
    let pop = match (behaviour.pop, instruction.opcode, sig) {
        (Some(n), _, _) => n as i32,
        (None, OpCode::Ret, _) => returns_value as i32,
        (None, OpCode::Newobj, Some(sig)) => sig.stack_argument_count(false) as i32,
        (None, OpCode::Calli, Some(sig)) => sig.stack_argument_count(true) as i32 + 1,
        (None, _, Some(sig)) => sig.stack_argument_count(true) as i32,
        (None, _, None) => 0,
    };
    let push = match (behaviour.push, sig) {
        (Some(n), _) => n as i32,
        (None, Some(sig)) => !sig.ret.is_void() as i32,
        (None, None) => 0,
    };
    (pop, push)
}

/// The maximum evaluation stack depth reached by `instructions`.
pub fn compute_max_stack(
    instructions: &[Instruction],
    handlers: &[ExceptionHandler],
    returns_value: bool,
) -> Result<u16> {
    let mut heights: Vec<Option<i32>> = vec![None; instructions.len() + 1];
    let mut work = vec![(0usize, 0i32)];
    for h in handlers {
        let start_height = match h.kind {
            HandlerKind::Catch(_) | HandlerKind::Filter(_) => 1,
            _ => 0,
        };
        work.push((h.handler_start.0, start_height));
        if let HandlerKind::Filter(f) = h.kind {
            work.push((f.0, 1));
        }
    }

    let mut max = 0;
    while let Some((mut index, mut height)) = work.pop() {
        loop {
            if index >= instructions.len() {
                break;
            }
            if heights[index].is_some() {
                break;
            }
            heights[index] = Some(height);
            // Capture the height on *entry* to this instruction too, not just after
            // it. A catch/filter handler begins with the exception already on the
            // stack (seeded height 1); if its first instruction pops it, the depth-1
            // entry is the method's true peak and must be counted — otherwise
            // `maxstack` is undercounted and the CLR rejects the body.
            max = max.max(height);
            let instruction = &instructions[index];
            let (pop, push) = stack_effect(instruction, returns_value);
            height = (height - pop).max(0) + push;
            max = max.max(height);

            match instruction.opcode.flow_control() {
                FlowControl::Branch => {
                    let Operand::Target(t) = instruction.operand else {
                        break;
                    };
                    if matches!(instruction.opcode, OpCode::Leave | OpCode::Leave_S) {
                        height = 0;
                    }
                    index = t.0;
                    continue;
                }
                FlowControl::CondBranch => match &instruction.operand {
                    Operand::Target(t) => work.push((t.0, height)),
                    Operand::Switch(ts) => work.extend(ts.iter().map(|t| (t.0, height))),
                    _ => {}
                },
                FlowControl::Return | FlowControl::Throw => break,
                _ => {}
            }
            index += 1;
        }
    }
    u16::try_from(max).map_err(|_| HaoError::WriteError("max stack overflow".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fix_operand_forms_borrows_when_nothing_changes() {
        let instructions = vec![Instruction::ldc_i4(0), Instruction::ret()];
        let fixed = fix_operand_forms(&instructions).unwrap();
        assert!(matches!(fixed, Cow::Borrowed(_)));
    }

    #[test]
    fn fix_operand_forms_promotes_oversized_variable_index() {
        let instructions = vec![
            Instruction::new(OpCode::Ldloc_S, Operand::Local(300)),
            Instruction::ret(),
        ];
        let fixed = fix_operand_forms(&instructions).unwrap();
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

        let fixed = fix_operand_forms(&instructions).unwrap();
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
        let calli = Instruction::new(OpCode::Calli, Operand::Sig(init_setter));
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

    #[test]
    fn fat_eh_section_size_errors_past_the_3_byte_limit() {
        // 699050 clauses -> 16_777_204 bytes, the largest that still fits 0xFFFFFF.
        assert_eq!(fat_eh_section_size(699_050).unwrap(), 0x00FF_FFF4);
        // One more clause overflows the 3-byte DataSize field: error, not truncate.
        assert!(fat_eh_section_size(699_051).is_err());
    }
}
