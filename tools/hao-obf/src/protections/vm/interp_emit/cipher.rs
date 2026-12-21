//! The LCG keystream cipher over the bytecode blob, shared with the
//! compressor and body-encryption payloads.

/// Multiplier of the LCG keystream that encrypts the bytecode blob. The blob is
/// stored xor'd with the keystream byte `(state >> 24)` — the LCG's high byte,
/// whose period is the full state rather than the short cycle of the low bits —
/// `state` advancing `state = state*A + C` (32-bit wrapping) per byte; the
/// `.cctor` decrypts it at VM startup. Shared by
/// the Rust-side encryption and the emitted decrypt loop so they stay in step.
///
/// `pub` so the compressor's loader-stub decrypt loop emits the *same* recurrence
/// over the same keystream rather than redefining the constants (see
/// [`crate::protections::compressor`]).
pub const LCG_A: i32 = 1_103_515_245;
/// Increment of the keystream LCG (see [`LCG_A`]).
pub const LCG_C: i32 = 12_345;

/// Encrypts `blob` with the LCG keystream seeded by `key` (the inverse of the
/// decrypt loop the `.cctor` emits).
///
/// The keystream is XORed byte-for-byte, so this function is its own inverse:
/// a devirtualizer recovers `key` from the emitted `.cctor` and calls this to
/// DECRYPT the blob before [`decode_all_with`](crate::protections::vm::isa::decode_all_with).
/// It is `pub` for exactly that reuse — keeping the decrypt identical to the
/// encrypt so the two can never drift.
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
