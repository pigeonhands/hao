//! The LCG keystream cipher over the bytecode blob, shared with the
//! compressor and body-encryption payloads.

use hao::dotnet::il::OpCode;
use hao::prelude::*;

/// Multiplier of the LCG keystream that encrypts the bytecode blob. The blob is
/// stored xor'd with the keystream byte `(state >> 24)` — the LCG's high byte,
/// whose period is the full state rather than the short cycle of the low bits —
/// `state` advancing `state = state*A + C` (32-bit wrapping) per byte; the
/// `.cctor` decrypts it at VM startup. Shared by
/// the Rust-side encryption and the emitted decrypt loop so they stay in step.
///
/// `pub` so every emitted decrypt loop ([`emit_decrypt_in_place`]) runs the
/// *same* recurrence.
pub const LCG_A: i32 = 1_103_515_245;
/// Increment of the keystream LCG (see [`LCG_A`]).
pub const LCG_C: i32 = 12_345;

/// Encrypts `blob` with the LCG keystream seeded by `key` (the inverse of the
/// decrypt loop the `.cctor` emits).
///
/// The keystream is XORed byte-for-byte, so this function is its own inverse:
/// decrypting is encrypting again with the same `key`.
pub fn decrypt_blob(blob: &[u8], key: i32) -> Vec<u8> {
    encrypt_blob(blob, key)
}

/// Encrypts `blob` with the LCG keystream seeded by `key`.
///
/// Identical to [`decrypt_blob`] — the keystream is XORed byte-for-byte, so the
/// operation is its own inverse. Exposed under this name so an encrypting caller
/// (the compressor packing its payload, the VM packing its bytecode) reads as an
/// *encrypt* while sharing the single keystream definition with the decrypt side.
pub fn encrypt_blob(blob: &[u8], key: i32) -> Vec<u8> {
    let mut state = key as u32;
    blob.iter()
        .map(|&b| {
            let ks = (state >> 24) as u8;
            state = state.wrapping_mul(LCG_A as u32).wrapping_add(LCG_C as u32);
            b ^ ks
        })
        .collect()
}

/// The two `int` locals of an emitted decrypt loop. A body with several loops
/// declares them once.
#[derive(Debug, Clone, Copy)]
pub(crate) struct DecryptLocals {
    state: u16,
    index: u16,
}

impl DecryptLocals {
    /// Declares the locals in the body being emitted.
    pub(crate) fn declare(e: &mut Emitter) -> Self {
        Self {
            state: e.declare_local(TypeSig::INT32),
            index: e.declare_local(TypeSig::INT32),
        }
    }
}

/// Emits the loop that decrypts a `byte[]` in place, the inverse of
/// [`encrypt_blob`]:
///
/// ```text
/// state = <seed>;
/// for (i = 0; i < array.Length; i++) {
///     array[i] = (byte)(array[i] ^ (state >>> 24));
///     state = state * LCG_A + LCG_C;
/// }
/// ```
///
/// `load_array` pushes the array and `load_seed` the seed.
pub(crate) fn emit_decrypt_in_place(
    e: &mut Emitter,
    DecryptLocals { state, index }: DecryptLocals,
    load_array: impl Fn(&mut Emitter),
    load_seed: impl FnOnce(&mut Emitter),
) {
    load_seed(e);
    e.stloc(state);
    e.ldc_i4(0).stloc(index);
    let top = e.label();
    let done = e.label();
    e.mark(top);
    e.ldloc(index);
    load_array(e);
    e.op(OpCode::Ldlen)
        .op(OpCode::Conv_I4)
        .branch(OpCode::Bge, done);
    load_array(e);
    e.ldloc(index);
    load_array(e);
    e.ldloc(index).op(OpCode::Ldelem_U1);
    e.ldloc(state).ldc_i4(24).op(OpCode::Shr_Un);
    e.op(OpCode::Xor).op(OpCode::Conv_U1).op(OpCode::Stelem_I1);
    e.ldloc(state)
        .ldc_i4(LCG_A)
        .op(OpCode::Mul)
        .ldc_i4(LCG_C)
        .op(OpCode::Add)
        .stloc(state);
    e.ldloc(index).ldc_i4(1).op(OpCode::Add).stloc(index);
    e.branch(OpCode::Br, top);
    e.mark(done);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The emitted `.cctor` decrypt loop is the exact inverse of
    /// [`encrypt_blob`]; mirror it in Rust to confirm it recovers the plaintext,
    /// and that the stored bytes are not the plaintext.
    #[test]
    fn encrypt_blob_round_trips() {
        let blob: Vec<u8> = (0u8..=200).cycle().take(777).collect();
        let key = 0x1234_5678;
        let enc = encrypt_blob(&blob, key);
        assert_ne!(enc, blob, "stored bytes are encrypted");

        // The decrypt the cctor emits: Code[i] ^= state >> 24; state = state*A + C.
        let mut state = key as u32;
        let dec: Vec<u8> = enc
            .iter()
            .map(|&b| {
                let out = b ^ (state >> 24) as u8;
                state = state.wrapping_mul(LCG_A as u32).wrapping_add(LCG_C as u32);
                out
            })
            .collect();
        assert_eq!(dec, blob);
    }
}
