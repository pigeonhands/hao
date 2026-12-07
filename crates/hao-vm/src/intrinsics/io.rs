//! `System.IO` intrinsics (`Stream` and `MemoryStream`).

use std::cell::RefCell;
use std::rc::Rc;

use hao::dotnet::il::{Instruction, Operand};
use hao::prelude::well_known::{
    AssemblyMethod, FileMethod, MemoryStreamMethod, StreamMethod, WellKnownMethod,
};

use crate::emul::Emulator;
use crate::interp::{FileIo, ResourceProvider};
use crate::value::{ByteStream, Native, Value};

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
    /// `File.ReadAllBytes(string)` — the file's bytes as a `byte[]` (gated IO).
    ReadFileBytes,
    /// `File.ReadAllText(string)` — the file's contents as a `string` (gated IO).
    ReadFileText,
    /// `Assembly.GetManifestResourceStream(string)` — a read-only stream over the
    /// named embedded resource's bytes (via the gated resource provider).
    ManifestResource,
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

pub(super) fn recognize_file(m: FileMethod) -> Option<Op> {
    match m {
        FileMethod::ReadAllBytes => Some(Op::ReadFileBytes),
        FileMethod::ReadAllText => Some(Op::ReadFileText),
    }
}

pub(super) fn recognize_assembly(m: AssemblyMethod) -> Option<Op> {
    match m {
        AssemblyMethod::GetManifestResourceStream => Some(Op::ManifestResource),
        _ => None,
    }
}

pub(super) fn apply(
    op: Op,
    emu: &mut Emulator,
    io: Option<&dyn FileIo>,
    resources: Option<&dyn ResourceProvider>,
) -> Option<()> {
    match op {
        // `File.Read*(path)`: read through the host IO handler if one is
        // installed; with none (the sandboxed default), the path is consumed
        // and the result is `Unknown`, exactly like an unmodeled call.
        Op::ReadFileBytes | Op::ReadFileText => {
            let path = match emu.pop() {
                Value::Str(p) => p,
                _ => return None,
            };
            let bytes = io.and_then(|io| io.read(&path));
            emu.push(match (op, bytes) {
                (Op::ReadFileBytes, Some(b)) => Value::Array(Rc::new(RefCell::new(
                    b.iter().map(|&x| Value::I32(x as i32)).collect(),
                ))),
                (Op::ReadFileText, Some(b)) => Value::Str(String::from_utf8_lossy(&b).into_owned()),
                _ => Value::Unknown,
            });
        }
        // `asm.GetManifestResourceStream(name)`: pop the name and the (ignored)
        // Assembly receiver; with a provider, push a read-only stream over the
        // named resource's bytes; otherwise (no provider / unknown name) degrade
        // to `Unknown`, exactly like an unmodeled call.
        Op::ManifestResource => {
            let name = emu.pop();
            let _receiver = emu.pop();
            let bytes = match name {
                Value::Str(n) => resources.and_then(|r| r.resource(&n)),
                _ => None,
            };
            match bytes {
                Some(b) => {
                    let data = Rc::new(RefCell::new(
                        b.iter().map(|&x| Value::I32(x as i32)).collect::<Vec<_>>(),
                    ));
                    emu.push(Value::Native(Native::new(ByteStream::new(data, false))));
                }
                None => emu.push(Value::Unknown),
            }
        }
        // `Stream.get_Length` returns `i64`.
        Op::StreamLength => {
            let len = stream(emu.pop())?.with::<ByteStream, _>(|s| s.len())?;
            emu.push(Value::I64(len as i64));
        }
        Op::StreamRead1 => {
            let byte = stream(emu.pop())?.with_mut::<ByteStream, _>(|s| s.read_byte())?;
            emu.push(Value::I32(byte));
        }
        Op::StreamReadBuf => {
            let count = usize::try_from(emu.pop().as_i32()?).ok()?;
            let offset = usize::try_from(emu.pop().as_i32()?).ok()?;
            let (buffer, s) = (emu.pop(), stream(emu.pop())?);
            let Value::Array(dst) = buffer else {
                return None;
            };
            let n = s.with_mut::<ByteStream, _>(|st| {
                let mut n = 0usize;
                for k in 0..count {
                    let byte = st.read_byte();
                    if byte < 0 {
                        break; // end of stream
                    }
                    match dst.borrow_mut().get_mut(offset + k) {
                        Some(slot) => *slot = Value::I32(byte),
                        None => break, // past the destination buffer
                    }
                    n += 1;
                }
                n
            })?;
            emu.push(Value::I32(n as i32));
        }
        Op::StreamWrite => {
            let count = usize::try_from(emu.pop().as_i32()?).ok()?;
            let offset = usize::try_from(emu.pop().as_i32()?).ok()?;
            let (buffer, s) = (emu.pop(), stream(emu.pop())?);
            let Value::Array(src) = buffer else {
                return None;
            };
            s.with_mut::<ByteStream, _>(|st| {
                for k in 0..count {
                    // Read the source byte (borrow released before the stream
                    // write, so a stream written from its own buffer doesn't
                    // double-borrow).
                    let byte = src
                        .borrow()
                        .get(offset + k)
                        .and_then(|v| v.as_i32())
                        .unwrap_or(0) as u8;
                    st.write_byte(byte)?;
                }
                Some(())
            })??;
        }
    }
    Some(())
}

/// The native handle behind a popped stream receiver, or `None` if it isn't one.
/// (Whether it is actually a [`ByteStream`] is then checked by the downcast in
/// [`Native::with`]/[`Native::with_mut`].)
fn stream(value: Value) -> Option<Native> {
    match value {
        Value::Native(n) => Some(n),
        _ => None,
    }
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
    emu.push(Value::Native(Native::new(ByteStream::new(buf, writable))));
    Some(())
}
