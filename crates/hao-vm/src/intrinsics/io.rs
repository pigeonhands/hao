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
    /// `Stream.CopyTo(Stream)` — drain the source and append to the destination.
    StreamCopyTo,
    /// `MemoryStream.ToArray()` — the stream's bytes as a fresh `byte[]`.
    StreamToArray,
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
        S::CopyTo => Some(Op::StreamCopyTo),
    }
}

pub(super) fn recognize_memorystream(m: MemoryStreamMethod) -> Option<Op> {
    match m {
        MemoryStreamMethod::ToArray => Some(Op::StreamToArray),
        // The ctors are handled on the `newobj` path (is_memorystream_ctor).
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
        // `source.CopyTo(dest)`: read every remaining byte of the source stream
        // and append it to the destination stream — the fold point for
        // `new DeflateStream(ms, Decompress).CopyTo(out)`, which lands the
        // inflated bytes in `out`.
        Op::StreamCopyTo => {
            let dest = stream(emu.pop())?;
            let src = stream(emu.pop())?;
            let bytes = src.with_mut::<ByteStream, _>(|st| {
                let mut out = Vec::new();
                loop {
                    let byte = st.read_byte();
                    if byte < 0 {
                        break;
                    }
                    out.push(byte as u8);
                }
                out
            })?;
            dest.with_mut::<ByteStream, _>(|st| {
                for byte in bytes {
                    st.write_byte(byte)?;
                }
                Some(())
            })??;
        }
        // `MemoryStream.ToArray()`: a fresh `byte[]` of the stream's whole buffer,
        // independent of position (as `MemoryStream.ToArray` returns the written
        // bytes, not just those from the current position).
        Op::StreamToArray => {
            let bytes = stream(emu.pop())?.with::<ByteStream, _>(|st| st.buf.borrow().clone())?;
            emu.push(Value::Array(Rc::new(RefCell::new(bytes))));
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

// --------------------------------------------------- compression (flate2) ----
//
// `System.IO.Compression` decompression. A `DeflateStream`/`GZipStream` opened in
// `Decompress` mode wrapping a known byte source folds — at `newobj` time — to a
// read-only [`ByteStream`] over the *inflated* bytes, so the stream the decoder
// reads (via `Read`/`CopyTo`/a `MemoryStream`'s `ToArray`) yields concrete
// decompressed output. `Compress` mode wraps a *destination* (a write-side flow we
// don't model) and declines, as does an unknown mode.
#[cfg(feature = "compression")]
pub(crate) use compression::{is_decompress_stream_ctor, newobj_decompress_stream, Codec};

#[cfg(feature = "compression")]
mod compression {
    use std::cell::RefCell;
    use std::io::Read;
    use std::rc::Rc;

    use hao::dotnet::il::{Instruction, Operand};
    use hao::prelude::well_known::{DeflateStreamMethod, GZipStreamMethod, WellKnownMethod};

    use crate::emul::Emulator;
    use crate::value::{ByteStream, Native, Value};

    use super::super::member_param_count;

    /// Which RFC format the wrapped stream decodes: raw DEFLATE (RFC 1951) for
    /// `DeflateStream`, gzip (RFC 1952) for `GZipStream`.
    #[derive(Clone, Copy, PartialEq, Eq)]
    pub(crate) enum Codec {
        Deflate,
        Gzip,
    }

    /// `CompressionMode.Decompress` — the only mode we fold (`Compress` is write-side).
    const DECOMPRESS: i32 = 0;

    /// The decompressing-stream ctor `insn` constructs, if it is one.
    pub(crate) fn is_decompress_stream_ctor(insn: &Instruction) -> Option<Codec> {
        let Operand::Token(t) = &insn.operand else {
            return None;
        };
        // `DeflateStream`/`GZipStream` live in a satellite assembly, which hao's
        // well-known resolver now handles (any WellKnownModule, not just corlib).
        match t.well_known_method()? {
            WellKnownMethod::DeflateStream(
                DeflateStreamMethod::New | DeflateStreamMethod::NewLeaveOpen,
            ) => Some(Codec::Deflate),
            WellKnownMethod::GZipStream(GZipStreamMethod::New | GZipStreamMethod::NewLeaveOpen) => {
                Some(Codec::Gzip)
            }
            _ => None,
        }
    }

    /// Handles `newobj DeflateStream|GZipStream(Stream, CompressionMode[, bool])`:
    /// pops the optional `leaveOpen` flag, the `CompressionMode`, and the inner
    /// stream; in `Decompress` mode, inflates the inner buffer and pushes a
    /// read-only [`ByteStream`] over the result. Declines (aborting the eval) for
    /// `Compress`/unknown mode or a non-stream inner.
    pub(crate) fn newobj_decompress_stream(
        insn: &Instruction,
        emu: &mut Emulator,
        codec: Codec,
    ) -> Option<()> {
        // 3-arg overload carries a trailing `leaveOpen` bool on top of the mode.
        if member_param_count(insn) >= 3 {
            emu.pop();
        }
        let mode = emu.pop().as_i32()?;
        let inner = match emu.pop() {
            Value::Native(n) => n,
            _ => return None,
        };
        if mode != DECOMPRESS {
            return None;
        }
        let compressed = inner.with::<ByteStream, _>(|s| {
            s.buf
                .borrow()
                .iter()
                .map(|v| v.as_i32().unwrap_or(0) as u8)
                .collect::<Vec<u8>>()
        })?;
        let inflated = inflate(codec, &compressed)?;
        let buf = Rc::new(RefCell::new(
            inflated.iter().map(|&b| Value::I32(b as i32)).collect(),
        ));
        emu.push(Value::Native(Native::new(ByteStream::new(buf, false))));
        Some(())
    }

    fn inflate(codec: Codec, bytes: &[u8]) -> Option<Vec<u8>> {
        let mut out = Vec::new();
        match codec {
            Codec::Deflate => flate2::read::DeflateDecoder::new(bytes)
                .read_to_end(&mut out)
                .ok()?,
            Codec::Gzip => flate2::read::GzDecoder::new(bytes)
                .read_to_end(&mut out)
                .ok()?,
        };
        Some(out)
    }
}
