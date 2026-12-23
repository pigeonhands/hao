//! `System.IO` intrinsics (`Stream` and `MemoryStream`).

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;

use hao::dotnet::il::MemberToken;
use hao::prelude::well_known::{
    AssemblyMethod, FileMethod, MemoryStreamMethod, StreamMethod, SystemType, WellKnownMethod,
};

use crate::emul::Emulator;
use crate::intrinsics::{exceptions, DefaultIntrinsics, Intrinsic, Thrown};
use crate::value::{Array, ArrayData, ByteStream, Native, StreamWriteError, Value};

use super::member_param_count;

pub(super) fn call(
    m: WellKnownMethod,
    emu: &mut Emulator,
    intrinsics: &DefaultIntrinsics,
) -> Option<Intrinsic> {
    use StreamMethod as S;
    use WellKnownMethod as W;
    match m {
        // `File.Read*(path)`: read through the host IO handler if one is
        // installed; with none (the sandboxed default), the path is consumed
        // and the result is `Unknown`, exactly like an unmodeled call.
        W::File(FileMethod::ReadAllBytes) | W::File(FileMethod::ReadAllText) => {
            let path = match emu.pop() {
                Value::Str(p) => p.to_string()?,
                _ => return None,
            };
            let bytes = intrinsics.io.and_then(|io| io.read(&path));
            emu.push(match (m, bytes) {
                (W::File(FileMethod::ReadAllBytes), Some(b)) => Value::byte_array(&b),
                (W::File(FileMethod::ReadAllText), Some(b)) => {
                    Value::Str(String::from_utf8_lossy(&b).into_owned().into())
                }
                _ => Value::Unknown,
            });
        }
        // `asm.GetManifestResourceStream(name)`: pop the name and the (ignored)
        // Assembly receiver; with a provider, push a read-only stream over the
        // named resource's bytes; otherwise (no provider / unknown name) degrade
        // to `Unknown`, exactly like an unmodeled call.
        W::Assembly(AssemblyMethod::GetManifestResourceStream) => {
            let name = emu.pop();
            let _receiver = emu.pop();
            let bytes = match name {
                Value::Str(n) => {
                    let n = n.to_string()?;
                    intrinsics.resources.and_then(|r| r.resource(&n))
                }
                _ => None,
            };
            match bytes {
                Some(b) => {
                    let data = Rc::new(RefCell::new(ArrayData::bytes(&b)));
                    emu.push(Value::Native(Native::new(ByteStream::new(data, false))));
                }
                None => emu.push(Value::Unknown),
            }
        }
        // `Stream.get_Length` returns `i64`.
        W::Stream(S::GetLength) => {
            let len = emu.pop().with_native(|s: &ByteStream| s.len())?;
            emu.push(Value::I64(len as i64));
        }
        W::Stream(S::ReadByte) => {
            let byte = emu
                .pop()
                .with_native_mut(|s: &mut ByteStream| s.read_byte())??;
            emu.push(Value::I32(byte));
        }
        W::Stream(S::Read) => {
            let (count, offset) = (emu.pop().as_i32()?, emu.pop().as_i32()?);
            let (buffer, stream) = (emu.pop(), emu.pop());
            // A stream that isn't modeled may check its arguments its own way.
            stream.with_native(|_: &ByteStream| ())?;
            let (dst, range) = match buffer_range(buffer, offset, count)? {
                Ok(range) => range,
                Err(exception) => return Some(Intrinsic::Threw(exception)),
            };
            let read = stream.with_native_mut(|st: &mut ByteStream| {
                let mut bytes = Vec::new();
                while bytes.len() < range.len() {
                    match st.read_byte()? {
                        -1 => break,
                        byte => bytes.push(Value::I32(byte)),
                    }
                }
                Some(bytes)
            })??;
            emu.charge_elements(read.len());
            crate::provenance::write(&dst)?
                .get_mut(range.start..range.start + read.len())?
                .clone_from_slice(&read);
            emu.push(Value::I32(read.len() as i32));
        }
        W::Stream(S::Write) => {
            let (count, offset) = (emu.pop().as_i32()?, emu.pop().as_i32()?);
            let (buffer, stream) = (emu.pop(), emu.pop());
            stream.with_native(|_: &ByteStream| ())?;
            let (src, range) = match buffer_range(buffer, offset, count)? {
                Ok(range) => range,
                Err(exception) => return Some(Intrinsic::Threw(exception)),
            };
            // Read first: a stream written from its own buffer must not see
            // the bytes it is writing. A byte that isn't known can't be
            // written as if it were.
            let bytes: Vec<u8> = src
                .borrow()
                .get(range)?
                .iter()
                .map(|byte| Some(byte.as_i32()? as u8))
                .collect::<Option<_>>()?;
            return write_all(&stream, &bytes, emu);
        }
        // `source.CopyTo(dest)`: read every remaining byte of the source stream
        // and append it to the destination stream — the fold point for
        // `new DeflateStream(ms, Decompress).CopyTo(out)`, which lands the
        // inflated bytes in `out`.
        W::Stream(S::CopyTo) => {
            let (dest, src) = (emu.pop(), emu.pop());
            let bytes = src.with_native_mut(|st: &mut ByteStream| {
                let mut out = Vec::new();
                loop {
                    match st.read_byte()? {
                        -1 => break,
                        byte => out.push(byte as u8),
                    }
                }
                Some(out)
            })??;
            emu.charge_elements(bytes.len());
            return write_all(&dest, &bytes, emu);
        }
        // `MemoryStream.ToArray()`: a fresh `byte[]` of the stream's whole buffer,
        // independent of position (as `MemoryStream.ToArray` returns the written
        // bytes, not just those from the current position).
        W::MemoryStream(MemoryStreamMethod::ToArray) => {
            let stream = emu.pop();
            let len = stream.with_native(|st: &ByteStream| st.len())?;
            emu.allocate(len.checked_mul(crate::emul::ELEMENT_BYTES)?)?;
            emu.charge_elements(len);
            let bytes = stream.with_native(|st: &ByteStream| st.buf.borrow().clone())?;
            emu.push(Value::Array(Rc::new(RefCell::new(bytes))));
        }
        _ => return Some(Intrinsic::Unhandled),
    }
    Some(Intrinsic::Applied)
}

/// The array and the elements of it that `Stream.Read` or `Stream.Write` is
/// given as `(buffer, offset, count)`, or the exception .NET throws before
/// touching the stream: `ArgumentNullException` for a null buffer,
/// `ArgumentOutOfRangeException` for a range that isn't inside it. `None` when
/// the buffer isn't known.
fn buffer_range(
    buffer: Value,
    offset: i32,
    count: i32,
) -> Option<Result<(Array, Range<usize>), Thrown>> {
    let throw = |exception| Some(Err(Thrown::new(exceptions::runtime(exception))));
    let array = match buffer {
        Value::Array(array) => array,
        Value::Null => return throw(SystemType::ArgumentNullException),
        _ => return None,
    };
    let length = array.borrow().len();
    let range = usize::try_from(offset)
        .ok()
        .zip(usize::try_from(count).ok())
        .and_then(|(start, count)| Some(start..start.checked_add(count)?))
        .filter(|range| range.end <= length);
    match range {
        Some(range) => Some(Ok((array, range))),
        None => throw(SystemType::ArgumentOutOfRangeException),
    }
}

/// `stream.Write(bytes)`: every byte or none. What the stream grows by is
/// charged to the heap budget, and the bytes written to the step budget. A
/// stream that isn't writable, or one over a fixed array the write would
/// run past, throws `NotSupportedException`.
fn write_all(stream: &Value, bytes: &[u8], emu: &mut Emulator) -> Option<Intrinsic> {
    let not_supported = || {
        Intrinsic::Threw(Thrown::new(exceptions::runtime(
            SystemType::NotSupportedException,
        )))
    };
    let (writable, expandable, growth) = stream
        .with_native(|st: &ByteStream| (st.writable, st.expandable, st.growth(bytes.len())))?;
    if !writable || (growth > 0 && !expandable) {
        return Some(not_supported());
    }
    emu.allocate(growth.checked_mul(crate::emul::ELEMENT_BYTES)?)?;
    emu.charge_elements(bytes.len());
    let written = stream.with_native_mut(|st: &mut ByteStream| {
        bytes.iter().try_for_each(|byte| st.write_byte(*byte))
    })?;
    Some(match written {
        Ok(()) => Intrinsic::Applied,
        Err(StreamWriteError::NotSupported) => not_supported(),
        Err(StreamWriteError::Unevaluable) => return None,
    })
}

/// Handles a modeled `MemoryStream` ctor, distinguished by argument count:
/// `MemoryStream()` is an empty growable writable stream;
/// `MemoryStream(byte[])` is writable over the array, whose length it can't
/// change; `MemoryStream(byte[], bool)` takes its writable flag. The backing
/// storage is shared, so writes land in the `byte[]` the caller keeps.
pub(crate) fn newobj_stream(callee: &MemberToken, emu: &mut Emulator) -> Option<()> {
    let stream = match member_param_count(callee) {
        0 => ByteStream::growable(),
        // `MemoryStream(byte[])` / `MemoryStream(byte[], bool)` — the optional
        // trailing `bool` (on top of the array) is the writable flag.
        n => {
            let writable = if n >= 2 {
                emu.pop().as_i32()? != 0
            } else {
                true
            };
            match emu.pop() {
                Value::Array(a) => ByteStream::new(a, writable),
                _ => return None,
            }
        }
    };
    emu.push(Value::Native(Native::new(stream)));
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
pub(crate) use compression::{newobj_decompress_stream, Codec};

#[cfg(feature = "compression")]
mod compression {
    use std::cell::RefCell;
    use std::io::Read;
    use std::rc::Rc;

    use hao::dotnet::il::MemberToken;

    use crate::emul::Emulator;
    use crate::value::{ArrayData, ByteStream, Native, Value};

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

    /// Handles `newobj DeflateStream|GZipStream(Stream, CompressionMode[, bool])`:
    /// pops the optional `leaveOpen` flag, the `CompressionMode`, and the inner
    /// stream; in `Decompress` mode, inflates what the inner stream has left
    /// from its current position and pushes a read-only [`ByteStream`] over the
    /// result. Declines (aborting the eval) for `Compress`/unknown mode, a
    /// non-stream inner, or a compressed byte that isn't known.
    pub(crate) fn newobj_decompress_stream(
        callee: &MemberToken,
        emu: &mut Emulator,
        codec: Codec,
    ) -> Option<()> {
        // 3-arg overload carries a trailing `leaveOpen` bool on top of the mode.
        if member_param_count(callee) >= 3 {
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
                .get(s.pos..)
                .unwrap_or_default()
                .iter()
                .map(|byte| Some(byte.as_i32()? as u8))
                .collect::<Option<Vec<u8>>>()
        })??;
        // Cap the inflated size at the run's remaining heap budget: a
        // decompression bomb (a tiny blob that inflates to gigabytes) in hostile
        // IL must not exhaust the host. Declining the fold leaves the `newobj`
        // unmodeled rather than allocating unboundedly.
        let inflated = inflate(codec, &compressed, emu.budget.heap_left)?;
        emu.allocate(inflated.len())?;
        let buf = Rc::new(RefCell::new(ArrayData::bytes(&inflated)));
        emu.push(Value::Native(Native::new(ByteStream::new(buf, false))));
        Some(())
    }

    /// Inflate `bytes`, reading at most `cap` decompressed bytes. `None` if the
    /// stream is malformed, or if it would inflate past `cap` (a decompression
    /// bomb) — detected by reading one byte beyond the cap.
    fn inflate(codec: Codec, bytes: &[u8], cap: usize) -> Option<Vec<u8>> {
        // One past the cap, so an output of exactly `cap + 1` is caught as a
        // bomb; saturating so an unbounded run (`cap == usize::MAX`) stays so.
        let read_limit = (cap as u64).saturating_add(1);
        let mut out = Vec::new();
        match codec {
            Codec::Deflate => flate2::read::DeflateDecoder::new(bytes)
                .take(read_limit)
                .read_to_end(&mut out)
                .ok()?,
            Codec::Gzip => flate2::read::GzDecoder::new(bytes)
                .take(read_limit)
                .read_to_end(&mut out)
                .ok()?,
        };
        if out.len() as u64 > cap as u64 {
            return None;
        }
        Some(out)
    }

    #[cfg(test)]
    mod tests {
        use super::{inflate, Codec};
        use std::io::Write;

        fn deflate(bytes: &[u8]) -> Vec<u8> {
            let mut enc =
                flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::best());
            enc.write_all(bytes).unwrap();
            enc.finish().unwrap()
        }

        #[test]
        fn inflate_refuses_a_bomb_past_the_cap() {
            // 8 MiB of zeros deflates to a few KiB but inflates large.
            let big = vec![0u8; 8 << 20];
            let compressed = deflate(&big);
            assert!(
                compressed.len() < big.len(),
                "the fixture must actually be a bomb"
            );
            // A cap below the inflated size refuses it...
            assert!(
                inflate(Codec::Deflate, &compressed, 1 << 20).is_none(),
                "inflating past the cap is refused"
            );
            // ...while a cap above it inflates fully.
            assert_eq!(
                inflate(Codec::Deflate, &compressed, 16 << 20)
                    .unwrap()
                    .len(),
                big.len()
            );
        }

        #[test]
        fn inflate_allows_output_exactly_at_the_cap() {
            let data = b"hao".repeat(1000);
            let compressed = deflate(&data);
            assert_eq!(
                inflate(Codec::Deflate, &compressed, data.len()).unwrap(),
                data,
                "output exactly at the cap is allowed"
            );
            assert!(
                inflate(Codec::Deflate, &compressed, data.len() - 1).is_none(),
                "one byte over the cap is refused"
            );
        }
    }
}
