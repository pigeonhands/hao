//! `System.IO` intrinsics (`Stream` and `MemoryStream`).

use std::cell::RefCell;
use std::rc::Rc;

use hao::dotnet::il::MemberToken;
use hao::prelude::well_known::{
    AssemblyMethod, FileMethod, MemoryStreamMethod, StreamMethod, WellKnownMethod,
};

use crate::emul::Emulator;
use crate::intrinsics::{DefaultIntrinsics, Intrinsic};
use crate::value::{ArrayData, ByteStream, Native, Value};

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
                .with_native_mut(|s: &mut ByteStream| s.read_byte())?;
            emu.push(Value::I32(byte));
        }
        W::Stream(S::Read) => {
            let count = usize::try_from(emu.pop().as_i32()?).ok()?;
            let offset = usize::try_from(emu.pop().as_i32()?).ok()?;
            let (buffer, stream) = (emu.pop(), emu.pop());
            let Value::Array(dst) = buffer else {
                return None;
            };
            let n = stream.with_native_mut(|st: &mut ByteStream| {
                let mut n = 0usize;
                for k in 0..count {
                    let byte = st.read_byte();
                    if byte < 0 {
                        break; // end of stream
                    }
                    let Some(mut dst) = crate::provenance::write(&dst) else {
                        break;
                    };
                    match dst.get_mut(offset + k) {
                        Some(slot) => *slot = Value::I32(byte),
                        None => break, // past the destination buffer
                    }
                    n += 1;
                }
                n
            })?;
            emu.push(Value::I32(n as i32));
        }
        W::Stream(S::Write) => {
            let count = usize::try_from(emu.pop().as_i32()?).ok()?;
            let offset = usize::try_from(emu.pop().as_i32()?).ok()?;
            let (buffer, stream) = (emu.pop(), emu.pop());
            let Value::Array(src) = buffer else {
                return None;
            };
            stream.with_native_mut(|st: &mut ByteStream| {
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
        W::Stream(S::CopyTo) => {
            let (dest, src) = (emu.pop(), emu.pop());
            let bytes = src.with_native_mut(|st: &mut ByteStream| {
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
            dest.with_native_mut(|st: &mut ByteStream| {
                for byte in bytes {
                    st.write_byte(byte)?;
                }
                Some(())
            })??;
        }
        // `MemoryStream.ToArray()`: a fresh `byte[]` of the stream's whole buffer,
        // independent of position (as `MemoryStream.ToArray` returns the written
        // bytes, not just those from the current position).
        W::MemoryStream(MemoryStreamMethod::ToArray) => {
            let bytes = emu
                .pop()
                .with_native(|st: &ByteStream| st.buf.borrow().clone())?;
            emu.push(Value::Array(Rc::new(RefCell::new(bytes))));
        }
        _ => return Some(Intrinsic::Unhandled),
    }
    Some(Intrinsic::Applied)
}

/// Handles a modeled `MemoryStream` ctor, distinguished by argument count:
/// `MemoryStream()` is an empty growable writable stream;
/// `MemoryStream(byte[])` is read-only over the array; `MemoryStream(byte[], bool)`
/// takes its writable flag. The backing storage is shared, so writes land in the
/// `byte[]` the caller keeps.
pub(crate) fn newobj_stream(callee: &MemberToken, emu: &mut Emulator) -> Option<()> {
    let (buf, writable) = match member_param_count(callee) {
        // `MemoryStream()` — empty, growable, writable.
        0 => (Rc::new(RefCell::new(ArrayData::bytes(&[]))), true),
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
    /// stream; in `Decompress` mode, inflates the inner buffer and pushes a
    /// read-only [`ByteStream`] over the result. Declines (aborting the eval) for
    /// `Compress`/unknown mode or a non-stream inner.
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
                .iter()
                .map(|v| v.as_i32().unwrap_or(0) as u8)
                .collect::<Vec<u8>>()
        })?;
        // Cap the inflated size at the run's remaining heap budget: a
        // decompression bomb (a tiny blob that inflates to gigabytes) in hostile
        // IL must not exhaust the host. Declining the fold leaves the `newobj`
        // unmodeled rather than allocating unboundedly.
        let inflated = inflate(codec, &compressed, emu.heap_left)?;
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
