use super::*;
use crate::{
    dotnet::signature::StandAloneSig,
    error::{HaoError, Result},
};

pub(crate) trait BodyResolver {
    fn member_token(&self, token: u32) -> Result<MemberToken>;
    /// The raw UTF-16 code units of the `#US` literal `token` names.
    fn user_string(&self, token: u32) -> Result<Vec<u16>>;
    fn stand_alone_sig(&self, token: u32) -> Result<StandAloneSig>;
}

pub(crate) const TINY_FORMAT: u8 = 0x2;
pub(crate) const FAT_FORMAT: u16 = 0x3;
pub(crate) const MORE_SECTS: u16 = 0x8;
pub(crate) const INIT_LOCALS: u16 = 0x10;
pub(crate) const SECT_EH_TABLE: u8 = 0x1;
pub(crate) const SECT_FAT_FORMAT: u8 = 0x40;
pub(crate) const SECT_MORE_SECTS: u8 = 0x80;

pub(crate) struct BodyReader<'a, R: BodyResolver> {
    data: &'a [u8],
    position: usize,
    resolver: &'a R,
}

enum RawOperand {
    Resolved(Operand),
    Target(i64),
    Switch(Vec<i64>),
}

impl<'a, R: BodyResolver> BodyReader<'a, R> {
    pub fn new(data: &'a [u8], resolver: &'a R) -> Self {
        Self {
            data,
            position: 0,
            resolver,
        }
    }

    fn error(&self, msg: &'static str) -> HaoError {
        HaoError::InvalidMethodBody(msg, self.position)
    }

    fn bytes<const N: usize>(&mut self) -> Result<[u8; N]> {
        let slice = self
            .data
            .get(self.position..self.position + N)
            .ok_or_else(|| self.error("unexpected end of method body"))?;
        self.position += N;
        Ok(slice.try_into().unwrap())
    }

    fn u8(&mut self) -> Result<u8> {
        self.bytes::<1>().map(|b| b[0])
    }

    fn u16(&mut self) -> Result<u16> {
        self.bytes().map(u16::from_le_bytes)
    }

    fn u32(&mut self) -> Result<u32> {
        self.bytes().map(u32::from_le_bytes)
    }

    pub fn read(mut self) -> Result<MethodBody> {
        let first = self.u8()?;
        let (max_stack, code_size, flags, locals_token) = if first & 0x3 == TINY_FORMAT {
            (8, (first >> 2) as usize, 0u16, 0u32)
        } else {
            self.position = 0;
            let flags_and_size = self.u16()?;
            if flags_and_size & 0x3 != FAT_FORMAT {
                return Err(self.error("unknown method header format"));
            }
            let header_size = (flags_and_size >> 12) as usize * 4;
            let max_stack = self.u16()?;
            let code_size = self.u32()? as usize;
            let locals_token = self.u32()?;
            self.position = header_size.max(12);
            (max_stack, code_size, flags_and_size & 0x0FFF, locals_token)
        };

        let locals = if locals_token != 0 {
            match self.resolver.stand_alone_sig(locals_token)? {
                StandAloneSig::Locals(locals) => locals,
                StandAloneSig::Method(_) => {
                    return Err(self.error("locals token is not a local signature"))
                }
            }
        } else {
            Vec::new()
        };

        let code_start = self.position;
        let code_end = code_start
            .checked_add(code_size)
            .filter(|&end| end <= self.data.len())
            .ok_or_else(|| self.error("code size is larger than the available data"))?;

        let estimated = estimated_instruction_count(code_size);
        let mut offsets = Vec::with_capacity(estimated);
        let mut raw = Vec::with_capacity(estimated);
        while self.position < code_end {
            offsets.push((self.position - code_start) as u32);
            raw.push(self.read_instruction(code_start, code_end)?);
        }
        if self.position != code_end {
            return Err(self.error("instruction overruns the method body"));
        }

        // `offsets` is strictly increasing (each instruction starts after the
        // previous one), so a label can be resolved by binary search instead of
        // a per-body hash map. The one-past-the-end offset (`code_size`) is the
        // end-of-method label.
        let label = |offset: i64| -> Result<Label> {
            u32::try_from(offset)
                .ok()
                .and_then(|o| {
                    if o == code_size as u32 {
                        Some(offsets.len())
                    } else {
                        offsets.binary_search(&o).ok()
                    }
                })
                .map(Label)
                .ok_or(HaoError::InvalidMethodBody(
                    "branch target is not on an instruction boundary",
                    offset as usize,
                ))
        };

        let instructions = raw
            .into_iter()
            .map(|(opcode, operand)| {
                let operand = match operand {
                    RawOperand::Resolved(op) => op,
                    RawOperand::Target(t) => Operand::Target(label(t)?),
                    RawOperand::Switch(ts) => {
                        Operand::Switch(ts.into_iter().map(label).collect::<Result<_>>()?)
                    }
                };
                Ok(Instruction { opcode, operand })
            })
            .collect::<Result<Vec<_>>>()?;

        let mut exception_handlers = Vec::new();
        if flags & MORE_SECTS != 0 {
            self.position = (code_end + 3) & !3;
            loop {
                let section_start = self.position;
                let kind = self.u8()?;
                let fat = kind & SECT_FAT_FORMAT != 0;
                let data_size = if fat {
                    let b = self.bytes::<3>()?;
                    u32::from_le_bytes([b[0], b[1], b[2], 0]) as usize
                } else {
                    let size = self.u8()? as usize;
                    self.u16()?;
                    size
                };
                if data_size < 4 {
                    return Err(self.error("method data section smaller than its header"));
                }
                if kind & SECT_EH_TABLE != 0 {
                    self.read_exception_clauses(fat, data_size, &label, &mut exception_handlers)?;
                }
                if kind & SECT_MORE_SECTS == 0 {
                    break;
                }
                // The next section follows this one's declared size, whatever
                // the clauses in it covered.
                self.position = (section_start + data_size + 3) & !3;
            }
        }

        Ok(MethodBody {
            max_stack,
            init_locals: flags & INIT_LOCALS != 0,
            locals,
            instructions,
            exception_handlers,
            // Debug info is written-only; reading a body never recovers it.
            debug: None,
        })
    }

    /// Reads the clauses of one exception-handling section whose header (of
    /// `data_size` bytes in all) was just read.
    fn read_exception_clauses(
        &mut self,
        fat: bool,
        data_size: usize,
        label: &impl Fn(i64) -> Result<Label>,
        exception_handlers: &mut Vec<ExceptionHandler>,
    ) -> Result<()> {
        let clause_size = if fat { 24 } else { 12 };
        let count = (data_size - 4) / clause_size;
        for _ in 0..count {
            let (flags, try_offset, try_length, handler_offset, handler_length) = if fat {
                (
                    self.u32()?,
                    self.u32()?,
                    self.u32()?,
                    self.u32()?,
                    self.u32()?,
                )
            } else {
                (
                    self.u16()? as u32,
                    self.u16()? as u32,
                    self.u8()? as u32,
                    self.u16()? as u32,
                    self.u8()? as u32,
                )
            };
            let class_or_filter = self.u32()?;
            let kind = match flags {
                0 => HandlerKind::Catch(
                    self.resolver
                        .member_token(class_or_filter)?
                        .as_type()
                        .ok_or_else(|| self.error("catch type is not a type token"))?,
                ),
                1 => HandlerKind::Filter(label(class_or_filter as i64)?),
                2 => HandlerKind::Finally,
                4 => HandlerKind::Fault,
                _ => return Err(self.error("unknown exception clause kind")),
            };
            exception_handlers.push(ExceptionHandler {
                kind,
                // Widen before summing: these are attacker-controlled `u32`s in
                // a fat clause, so `offset + length` would overflow (debug panic /
                // release wrap) on a malformed body. `label` range-checks the sum.
                try_start: label(try_offset as i64)?,
                try_end: label(try_offset as i64 + try_length as i64)?,
                handler_start: label(handler_offset as i64)?,
                handler_end: label(handler_offset as i64 + handler_length as i64)?,
            });
        }
        Ok(())
    }

    fn read_instruction(
        &mut self,
        code_start: usize,
        code_end: usize,
    ) -> Result<(OpCode, RawOperand)> {
        let first = self.u8()? as u16;
        let value = if first == 0xFE {
            0xFE00 | self.u8()? as u16
        } else {
            first
        };
        let opcode =
            OpCode::from_repr(value).ok_or(HaoError::InvalidOpCode(value, self.position))?;

        let relative = |this: &Self, delta: i64| (this.position - code_start) as i64 + delta;

        let operand = match opcode.operand_type() {
            OperandType::None => RawOperand::Resolved(Operand::None),
            OperandType::ShortI => {
                let b = self.u8()?;
                let v = if opcode == OpCode::Ldc_I4_S {
                    b as i8 as i32
                } else {
                    b as i32
                };
                RawOperand::Resolved(Operand::Int32(v))
            }
            OperandType::I => RawOperand::Resolved(Operand::Int32(self.u32()? as i32)),
            OperandType::I8 => {
                RawOperand::Resolved(Operand::Int64(i64::from_le_bytes(self.bytes()?)))
            }
            OperandType::ShortR => {
                RawOperand::Resolved(Operand::Float32(f32::from_le_bytes(self.bytes()?)))
            }
            OperandType::R => {
                RawOperand::Resolved(Operand::Float64(f64::from_le_bytes(self.bytes()?)))
            }
            OperandType::ShortBranch => {
                let delta = self.u8()? as i8 as i64;
                RawOperand::Target(relative(self, delta))
            }
            OperandType::Branch => {
                let delta = self.u32()? as i32 as i64;
                RawOperand::Target(relative(self, delta))
            }
            OperandType::Switch => {
                let count = self.u32()? as usize;
                // Bound against the end of the code, not the whole body: the
                // switch table must fit inside the method's code so it can't
                // read targets out of the following exception-handler sections.
                if count > code_end.saturating_sub(self.position) / 4 {
                    return Err(self.error("switch has more targets than data"));
                }
                let deltas = (0..count)
                    .map(|_| self.u32().map(|d| d as i32 as i64))
                    .collect::<Result<Vec<_>>>()?;
                let base = (self.position - code_start) as i64;
                RawOperand::Switch(deltas.into_iter().map(|d| base + d).collect())
            }
            OperandType::ShortVar => {
                let index = self.u8()? as u16;
                RawOperand::Resolved(var_operand(opcode, index))
            }
            OperandType::Var => {
                let index = self.u16()?;
                RawOperand::Resolved(var_operand(opcode, index))
            }
            OperandType::Method | OperandType::Field | OperandType::Type | OperandType::Tok => {
                let token = self.u32()?;
                RawOperand::Resolved(Operand::Token(self.resolver.member_token(token)?))
            }
            OperandType::String => {
                let token = self.u32()?;
                let units = self.resolver.user_string(token)?;
                RawOperand::Resolved(match String::from_utf16(&units) {
                    Ok(value) => Operand::String(value),
                    Err(_) => Operand::RawString(units),
                })
            }
            OperandType::Sig => {
                let token = self.u32()?;
                match self.resolver.stand_alone_sig(token)? {
                    StandAloneSig::Method(sig) => RawOperand::Resolved(Operand::Sig(Box::new(sig))),
                    StandAloneSig::Locals(_) => {
                        return Err(self.error("calli with a local signature"))
                    }
                }
            }
        };
        Ok((opcode, operand))
    }
}

/// How many instructions to reserve room for up front in a body of
/// `code_size` bytes. Most IL instructions are one or two bytes, so half the
/// size is a close estimate; it is capped so a malformed header claiming a huge
/// body cannot force a huge allocation before any instruction is read.
fn estimated_instruction_count(code_size: usize) -> usize {
    const MAX_RESERVED_INSTRUCTIONS: usize = 1 << 14;
    (code_size / 2).min(MAX_RESERVED_INSTRUCTIONS)
}

fn var_operand(opcode: OpCode, index: u16) -> Operand {
    match opcode {
        OpCode::Ldarg_S
        | OpCode::Ldarga_S
        | OpCode::Starg_S
        | OpCode::Ldarg
        | OpCode::Ldarga
        | OpCode::Starg => Operand::Arg(index),
        // Every other opcode with a variable-index operand names a local.
        _ => Operand::Local(index),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct NoResolver;
    impl BodyResolver for NoResolver {
        fn member_token(&self, _: u32) -> Result<MemberToken> {
            Err(HaoError::InvalidMethodBody("no resolver in test", 0))
        }
        fn user_string(&self, _: u32) -> Result<Vec<u16>> {
            Err(HaoError::InvalidMethodBody("no resolver in test", 0))
        }
        fn stand_alone_sig(&self, _: u32) -> Result<StandAloneSig> {
            Err(HaoError::InvalidMethodBody("no resolver in test", 0))
        }
    }

    /// A fat method body with a fat EH clause whose `try_offset + try_length`
    /// overflows `u32`. The sum must be widened before adding, or this panics in
    /// debug (release would wrap); either way it must resolve to a clean `Err`,
    /// never a panic, on this malformed (attacker-controlled) input.
    #[test]
    fn fat_eh_offset_overflow_is_an_error_not_a_panic() {
        #[rustfmt::skip]
        let body: [u8; 44] = [
            0x0B, 0x30,             // fat header: flags = fat | more_sects, size = 3 dwords
            0x08, 0x00,             // max_stack = 8
            0x01, 0x00, 0x00, 0x00, // code_size = 1
            0x00, 0x00, 0x00, 0x00, // local_var_sig_tok = 0 (no resolver call)
            0x2A,                   // code: ret
            0x00, 0x00, 0x00,       // pad to the 4-byte section boundary
            0x41,                   // section kind: EH table | fat
            0x1C, 0x00, 0x00,       // data size = 28 (4 header + 24 clause)
            0x02, 0x00, 0x00, 0x00, // clause flags = Finally (no class token to resolve)
            0x01, 0x00, 0x00, 0x00, // try_offset = 1 (a valid boundary, so try_start is Ok)
            0xFF, 0xFF, 0xFF, 0xFF, // try_length = u32::MAX -> try_offset + try_length overflows
            0x00, 0x00, 0x00, 0x00, // handler_offset = 0
            0x00, 0x00, 0x00, 0x00, // handler_length = 0
            0x00, 0x00, 0x00, 0x00, // class_or_filter
        ];
        let resolver = NoResolver;
        let result = BodyReader::new(&body, &resolver).read();
        assert!(
            result.is_err(),
            "overflowing EH offsets should error, not panic"
        );
    }

    /// A small `ret` body followed by the given method data sections.
    fn body_with_sections(sections: &[u8]) -> Vec<u8> {
        #[rustfmt::skip]
        let mut body = vec![
            0x0B, 0x30,             // fat header: flags = fat | more_sects, size = 3 dwords
            0x08, 0x00,             // max_stack = 8
            0x03, 0x00, 0x00, 0x00, // code_size = 3
            0x00, 0x00, 0x00, 0x00, // local_var_sig_tok = 0
            0x00, 0x00, 0x2A,       // code: nop; nop; ret
            0x00,                   // pad to the 4-byte section boundary
        ];
        body.extend_from_slice(sections);
        body
    }

    /// A small EH section holding one `finally` clause over `try 0..1, handler 1..2`.
    const SMALL_FINALLY_CLAUSE: [u8; 12] = [
        0x02, 0x00, // flags = Finally
        0x00, 0x00, 0x01, // try_offset = 0, try_length = 1
        0x01, 0x00, 0x01, // handler_offset = 1, handler_length = 1
        0x00, 0x00, 0x00, 0x00, // class_or_filter
    ];

    /// Each section is stepped over by its declared `DataSize`, so trailing
    /// bytes after the last clause don't get read as the next section header.
    #[test]
    fn next_section_starts_after_the_declared_data_size() {
        let mut sections = vec![0x81, 20, 0x00, 0x00]; // EH | more_sects, size 4 + 12 + 4 spare
        sections.extend_from_slice(&SMALL_FINALLY_CLAUSE);
        sections.extend_from_slice(&[0xEE; 4]); // spare bytes inside the section
        sections.extend_from_slice(&[0x01, 16, 0x00, 0x00]); // EH, size 4 + 12
        sections.extend_from_slice(&SMALL_FINALLY_CLAUSE);
        let body = body_with_sections(&sections);
        let parsed = BodyReader::new(&body, &NoResolver).read().unwrap();
        assert_eq!(parsed.exception_handlers.len(), 2);
    }

    /// A data section that is not an exception table is skipped, not an error.
    #[test]
    fn non_exception_sections_are_skipped() {
        let mut sections = vec![0x80, 8, 0x00, 0x00, 0xAA, 0xBB, 0xCC, 0xDD]; // more_sects only
        sections.extend_from_slice(&[0x01, 16, 0x00, 0x00]);
        sections.extend_from_slice(&SMALL_FINALLY_CLAUSE);
        let body = body_with_sections(&sections);
        let parsed = BodyReader::new(&body, &NoResolver).read().unwrap();
        assert_eq!(parsed.exception_handlers.len(), 1);
    }

    /// A section whose size can't even cover its header would make the reader
    /// spin in place; it is an error.
    #[test]
    fn undersized_section_is_an_error() {
        let body = body_with_sections(&[0x80, 0x00, 0x00, 0x00, 0x80, 0x00, 0x00, 0x00]);
        assert!(BodyReader::new(&body, &NoResolver).read().is_err());
    }

    #[test]
    fn instruction_reserve_is_capped() {
        assert_eq!(estimated_instruction_count(10), 5);
        assert!(estimated_instruction_count(u32::MAX as usize) <= 1 << 14);
    }

    /// Branch targets resolve to the right instruction index, including the
    /// one-past-the-end (end-of-method) label. Guards the binary-search label
    /// lookup that replaced the per-body hash map.
    #[test]
    fn branch_labels_resolve_by_binary_search() {
        // Tiny method: br.s +1 ; nop ; ret. The branch targets `ret`.
        let body = [
            0x12, // tiny header, code_size = 4
            0x2B, 0x01, // br.s +1
            0x00, // nop
            0x2A, // ret
        ];
        let resolver = NoResolver;
        let parsed = BodyReader::new(&body, &resolver).read().unwrap();
        assert_eq!(parsed.instructions[0].opcode, OpCode::Br_S);
        assert_eq!(parsed.instructions[0].operand, Operand::Target(Label(2)));
        assert_eq!(parsed.instructions[1].opcode, OpCode::Nop);
        assert_eq!(parsed.instructions[2].opcode, OpCode::Ret);

        // Tiny method: br.s +1 ; ret. The branch targets the end of the method,
        // i.e. the label equal to `instructions.len()`.
        let body = [
            0x0E, // tiny header, code_size = 3
            0x2B, 0x01, // br.s +1 -> one past the last instruction
            0x2A, // ret
        ];
        let parsed = BodyReader::new(&body, &resolver).read().unwrap();
        assert_eq!(parsed.instructions[0].operand, Operand::Target(Label(2)));
        assert_eq!(parsed.instructions.len(), 2);
    }

    /// A `switch` whose target count would fit in the whole body (including the
    /// trailing EH section) but not in the code must be rejected, so it can't
    /// read its jump table out of the exception-handler data. The count check
    /// has to bound against `code_end`, not `data.len()`.
    #[test]
    fn switch_count_is_bounded_by_the_code_not_the_eh_section() {
        #[rustfmt::skip]
        let body: [u8; 40] = [
            0x0B, 0x30,             // fat header: flags = fat | more_sects, size = 3 dwords
            0x08, 0x00,             // max_stack = 8
            0x05, 0x00, 0x00, 0x00, // code_size = 5 (just the switch opcode + count)
            0x00, 0x00, 0x00, 0x00, // local_var_sig_tok = 0
            0x45,                   // switch
            0x02, 0x00, 0x00, 0x00, // count = 2 -> needs 8 bytes of targets past code_end
            // Bytes a buggy reader would treat as switch targets (padding + a
            // would-be EH section); only reachable past the 5-byte code.
            0, 0, 0,                // pad to the 4-byte section boundary
            0x41, 0x1C, 0x00, 0x00, // section: EH table | fat, size = 28
            0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        ];
        let resolver = NoResolver;
        let err = BodyReader::new(&body, &resolver)
            .read()
            .expect_err("switch reaching into the EH section should error");
        assert!(
            matches!(err, HaoError::InvalidMethodBody(msg, _) if msg == "switch has more targets than data"),
            "expected the switch bound to reject it, got {err:?}",
        );
    }
}
