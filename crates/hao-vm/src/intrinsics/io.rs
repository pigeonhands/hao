//! `System.IO` intrinsics (`Stream` and `MemoryStream`).

use std::cell::RefCell;
use std::rc::Rc;

use hao::dotnet::il::{Instruction, Operand};
use hao::prelude::well_known::{MemoryStreamMethod, StreamMethod, WellKnownMethod};

use crate::emul::Emulator;
use crate::value::{ByteStream, Value};

use super::member_param_count;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Op {
    /// `Stream.get_Length` on a modeled `MemoryStream`.
    StreamLength,
    /// `Stream.ReadByte` — read one byte and advance (or -1 at end).
    StreamRead1,
    /// `Stream.Read(byte[], int, int)` — read into a buffer and advance.
    StreamReadBuf,
    /// `Stream.Write(byte[], int, int)` — write from a buffer and advance.
    StreamWrite,
}

pub(super) fn recognize(m: StreamMethod) -> Option<Op> {
    use StreamMethod as S;
    match m {
        S::GetLength => Some(Op::StreamLength),
        S::ReadByte => Some(Op::StreamRead1),
        S::Read => Some(Op::StreamReadBuf),
        S::Write => Some(Op::StreamWrite),
        _ => None,
    }
}

pub(super) fn apply(op: Op, emu: &mut Emulator) -> Option<()> {
    match op {
        // `Stream.get_Length` returns `i64`.
        Op::StreamLength => match emu.pop() {
            Value::Stream(s) => emu.push(Value::I64(s.borrow().len() as i64)),
            _ => return None,
        },
        Op::StreamRead1 => match emu.pop() {
            Value::Stream(s) => {
                let byte = s.borrow_mut().read_byte();
                emu.push(Value::I32(byte));
            }
            _ => return None,
        },
        Op::StreamReadBuf => {
            let count = usize::try_from(emu.pop().as_i32()?).ok()?;
            let offset = usize::try_from(emu.pop().as_i32()?).ok()?;
            let (buffer, stream) = (emu.pop(), emu.pop());
            let (Value::Array(dst), Value::Stream(s)) = (buffer, stream) else {
                return None;
            };
            let mut n = 0usize;
            for k in 0..count {
                let byte = s.borrow_mut().read_byte();
                if byte < 0 {
                    break; // end of stream
                }
                match dst.borrow_mut().get_mut(offset + k) {
                    Some(slot) => *slot = Value::I32(byte),
                    None => break, // past the destination buffer
                }
                n += 1;
            }
            emu.push(Value::I32(n as i32));
        }
        Op::StreamWrite => {
            let count = usize::try_from(emu.pop().as_i32()?).ok()?;
            let offset = usize::try_from(emu.pop().as_i32()?).ok()?;
            let (buffer, stream) = (emu.pop(), emu.pop());
            let (Value::Array(src), Value::Stream(s)) = (buffer, stream) else {
                return None;
            };
            for k in 0..count {
                // Read the source byte (borrow released before the stream write,
                // so a stream written from its own buffer doesn't double-borrow).
                let byte = src
                    .borrow()
                    .get(offset + k)
                    .and_then(|v| v.as_i32())
                    .unwrap_or(0) as u8;
                s.borrow_mut().write_byte(byte)?;
            }
        }
    }
    Some(())
}

/// Whether `insn` is a modeled `MemoryStream` constructor (`MemoryStream()`,
/// `MemoryStream(byte[])`, or the writable `MemoryStream(byte[], bool)`).
///
/// [`MemberToken::well_known_method`](hao::dotnet::il::MemberToken::well_known_method)
/// resolves overloads by name only, so every `MemoryStream` `.ctor` collapses to
/// the first-declared one; matching all three ctor variants recognizes any of
/// them regardless of declaration order. The read/write split is decided later
/// from the actual argument count, which is signature-accurate.
pub(crate) fn is_memorystream_ctor(insn: &Instruction) -> bool {
    use MemoryStreamMethod as M;
    matches!(
        &insn.operand,
        Operand::Token(t) if matches!(
            t.well_known_method(),
            Some(WellKnownMethod::MemoryStream(
                M::New | M::NewBytes | M::NewFromArrayWritable
            ))
        )
    )
}

/// Handles a modeled `MemoryStream` ctor, distinguished by argument count (the
/// overloads are name-collapsed, so [`is_memorystream_ctor`] can't tell them
/// apart): `MemoryStream()` is an empty growable writable stream;
/// `MemoryStream(byte[])` is read-only over the array; `MemoryStream(byte[], bool)`
/// takes its writable flag. The backing storage is shared, so writes land in the
/// `byte[]` the caller keeps.
pub(crate) fn newobj_stream(insn: &Instruction, emu: &mut Emulator) -> Option<()> {
    let (buf, writable) = match member_param_count(insn) {
        // `MemoryStream()` — empty, growable, writable.
        0 => (Rc::new(RefCell::new(Vec::new())), true),
        // `MemoryStream(byte[])` / `MemoryStream(byte[], bool)` — the optional
        // trailing `bool` (on top of the array) is the writable flag.
        n => {
            let writable = if n >= 2 {
                emu.pop().as_i32()? != 0
            } else {
                false
            };
            match emu.pop() {
                Value::Array(a) => (a, writable),
                _ => return None,
            }
        }
    };
    emu.push(Value::Stream(Rc::new(RefCell::new(ByteStream::new(
        buf, writable,
    )))));
    Some(())
}
