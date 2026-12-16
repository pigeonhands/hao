//! Composable, self-describing image trailers shared by the tamper-detection
//! protections ([`AntiTamper`](super::anti_tamper) and
//! [`Integrity`](super::integrity)).
//!
//! Each protection appends a *framed* trailer to the written image via its
//! writer hook, and injects a runtime check that locates its own frame to
//! recover the body it protects. A frame is laid out at the very end of the
//! image as
//!
//! ```text
//!   [ payload ][ u32 payload_len ][ u32 magic ]   (both integers little-endian)
//! ```
//!
//! Because every frame records its own length and a protection-specific magic,
//! a verify can walk the frames from the end of the file, skipping any frame
//! that isn't its own, and so recover exactly the bytes that existed when *its*
//! hook ran — regardless of how many other trailers were stacked after it, or in
//! what order. Enabling both protections therefore composes cleanly: each hook
//! appends its frame, and each verify peels the frames above its own.
//!
//! The body a frame protects is everything before that frame (which may itself
//! contain earlier frames — exactly what the earlier protection's hook hashed).

use hao::dotnet::il::MethodBody;
use hao::prelude::*;

/// A frame's fixed overhead: a `u32` payload length plus a `u32` magic.
pub(crate) const FRAME_OVERHEAD: usize = 8;

/// Magic tagging the [`AntiTamper`](super::anti_tamper) FNV frame (`"HTMA"`).
pub(crate) const MAGIC_ANTITAMPER: u32 = 0x414D_5448;

/// Magic tagging the [`Integrity`](super::integrity) RSA-signature frame (`"GTNI"`).
#[cfg(feature = "integrity")]
pub(crate) const MAGIC_INTEGRITY: u32 = 0x494E_5447;

/// Appends a framed trailer carrying `payload`, tagged with `magic`, to the end
/// of the written image. The matching runtime walk is [`frame_start_body`].
pub(crate) fn append_frame(bytes: &mut Vec<u8>, payload: &[u8], magic: u32) {
    bytes.extend_from_slice(payload);
    bytes.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&magic.to_le_bytes());
}

/// Pushes the little-endian `u32` at `data[(pos - minus) + k]` for byte `k`.
fn emit_byte(e: &mut Emitter, data_arg: u16, pos: u16, minus: i32, k: i32) {
    e.ldarg(data_arg).ldloc(pos).ldc_i4(minus).op(OpCode::Sub);
    if k > 0 {
        e.ldc_i4(k).op(OpCode::Add);
    }
    e.op(OpCode::Ldelem_U1);
}

/// Pushes the little-endian `u32` stored at `data[pos - minus ..]`.
fn emit_read_u32(e: &mut Emitter, data_arg: u16, pos: u16, minus: i32) {
    emit_byte(e, data_arg, pos, minus, 0);
    for k in 1..4 {
        emit_byte(e, data_arg, pos, minus, k);
        e.ldc_i4(k * 8).op(OpCode::Shl).op(OpCode::Or);
    }
}

/// The body of `FrameStart(byte[] data) -> int`: walks the frames from the end
/// of `data` and returns the offset at which the frame tagged with `magic`
/// begins (its payload start), or `-1` if no such frame is present.
///
/// The injected verify slices `data[0 .. FrameStart]` as the protected body and
/// reads its payload starting at `FrameStart`. A `-1` (or a corrupt frame) makes
/// the subsequent slice throw, so a stripped trailer fails closed.
pub(crate) fn frame_start_body(magic: u32) -> MethodBody {
    Emitter::build(move |e| {
        let pos = e.declare_local(TypeSig::INT32);
        let m = e.declare_local(TypeSig::INT32);
        let flen = e.declare_local(TypeSig::INT32);
        let pstart = e.declare_local(TypeSig::INT32);
        let top = e.label();
        let found = e.label();
        let neg = e.label();

        e.ldarg(0).op(OpCode::Ldlen).op(OpCode::Conv_I4).stloc(pos);
        e.mark(top);
        // if (pos < 8) return -1;   (expressed as `pos < 8` → branch when below)
        e.ldloc(pos)
            .ldc_i4(FRAME_OVERHEAD as i32)
            .branch(OpCode::Blt, neg);
        // m = ReadU32(data, pos - 4); flen = ReadU32(data, pos - 8);
        emit_read_u32(e, 0, pos, 4);
        e.stloc(m);
        emit_read_u32(e, 0, pos, FRAME_OVERHEAD as i32);
        e.stloc(flen);
        // pstart = pos - 8 - flen;
        e.ldloc(pos)
            .ldc_i4(FRAME_OVERHEAD as i32)
            .op(OpCode::Sub)
            .ldloc(flen)
            .op(OpCode::Sub)
            .stloc(pstart);
        // if (pstart < 0) return -1;
        e.ldloc(pstart).ldc_i4(0).branch(OpCode::Blt, neg);
        // if (m == magic) return pstart;
        e.ldloc(m).ldc_i4(magic as i32).branch(OpCode::Beq, found);
        // pos = pstart; loop.
        e.ldloc(pstart).stloc(pos);
        e.branch(OpCode::Br, top);

        e.mark(neg);
        e.ldc_i4(-1).ret();
        e.mark(found);
        e.ldloc(pstart).ret();
    })
}

/// The body of `Slice(byte[] data, int off, int len) -> byte[]`: a fresh
/// `len`-byte array holding `data[off .. off + len]`, via `Buffer.BlockCopy`. A
/// negative `len`/`off` (e.g. a `FrameStart` of `-1`) throws, failing closed.
///
/// `array(len)` resolves the `byte` element token from the module (so no
/// separately imported `byte_tok` is needed), and `Buffer.BlockCopy` is a plain
/// static call — the body is EH-free, so it stays VM-interpretable.
pub(crate) fn slice_body(
    module: &mut Module,
    block_copy: impl Into<MemberToken>,
) -> hao::error::Result<MethodBody> {
    let block_copy = block_copy.into();
    hao::managed_body! {
        module: &mut *module,
        methods { block_copy: static block_copy },
        params(data: [u8], off: i32, len: i32),
        result: [u8],
        body {
            let result: [u8] = array(len);
            // Buffer.BlockCopy(data, off, result, 0, len)
            block_copy(data, off, result, 0, len);
            return result;
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn append_frame_layout() {
        let mut bytes = vec![1, 2, 3];
        append_frame(&mut bytes, &[0xAA, 0xBB], MAGIC_ANTITAMPER);
        // body unchanged, then payload, then u32 len, then u32 magic.
        assert_eq!(bytes[..3], [1, 2, 3]);
        assert_eq!(bytes[3..5], [0xAA, 0xBB]);
        assert_eq!(bytes[5..9], 2u32.to_le_bytes());
        assert_eq!(bytes[9..13], MAGIC_ANTITAMPER.to_le_bytes());
        assert_eq!(bytes.len(), 3 + 2 + FRAME_OVERHEAD);
    }

    #[cfg(feature = "integrity")]
    #[test]
    fn magics_are_distinct() {
        assert_ne!(MAGIC_ANTITAMPER, MAGIC_INTEGRITY);
    }
}
