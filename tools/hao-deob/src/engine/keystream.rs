//! The LCG keystream that XOR-encrypts an embedded blob, and its recovery
//! from the loop that decrypts it.

use hao::dotnet::il::{Const, Instruction, OpCode};

use crate::engine::il_shape::{is_i4, loaded_local, stored_local};

/// The multiplier assumed when the `* a + c` constants can't be read out of a
/// decrypt loop: the common `rand()` recurrence.
pub(crate) const DEFAULT_A: u32 = 1_103_515_245;
/// The increment assumed with [`DEFAULT_A`].
pub(crate) const DEFAULT_C: u32 = 12_345;

/// A keystream LCG that XOR-encrypts a blob: `state = state*a + c` (32-bit
/// wrapping), keystream byte `state >> 24`, seeded by `seed`. All three fields
/// are recovered from the emitted decrypt loop by [`recover_lcg`].
#[derive(Debug, Clone, Copy)]
pub(crate) struct Lcg {
    pub(crate) seed: i32,
    pub(crate) a: u32,
    pub(crate) c: u32,
}

impl Lcg {
    /// Decrypts `blob` byte for byte with the keystream. XOR is self-inverse,
    /// so this is the encrypt step run again.
    pub(crate) fn decrypt(&self, blob: &[u8]) -> Vec<u8> {
        let mut state = self.seed as u32;
        blob.iter()
            .map(|&b| {
                let ks = (state >> 24) as u8;
                state = state.wrapping_mul(self.a).wrapping_add(self.c);
                b ^ ks
            })
            .collect()
    }
}

/// Recovers the LCG a decrypt loop in `instrs` runs, seed *and* recurrence.
/// The loop derives the keystream byte from the state local, either
/// as its low byte (`ldloc state; ldc.i4 0xff; and`) or its high byte (`ldloc
/// state; ldc.i4 24; shr.un`), so the `ldloc state` feeding that extraction pins
/// the state local; the seed is the constant stored into it before the loop
/// (`ldc.i4 seed; stloc state`), and the multiplier/increment are read from the
/// update `ldloc state; ldc a; mul; ldc c; add; stloc state` (falling back to
/// [`DEFAULT_A`] and [`DEFAULT_C`] if the update isn't in that shape).
pub(crate) fn recover_lcg(instrs: &[Instruction]) -> Option<Lcg> {
    let state = instrs.windows(3).find_map(|w| {
        let extracts_keystream_byte = (is_i4(&w[1], 0xff) && w[2].opcode == OpCode::And)
            || (is_i4(&w[1], 24) && w[2].opcode == OpCode::Shr_Un);
        extracts_keystream_byte
            .then(|| loaded_local(&w[0]))
            .flatten()
    })?;
    let seed = instrs.windows(2).find_map(|w| {
        let k = match w[0].const_value() {
            Some(Const::I4(v)) => v,
            _ => return None,
        };
        (stored_local(&w[1]) == Some(state)).then_some(k)
    })?;
    let (a, c) = recover_lcg_recurrence(instrs, state).unwrap_or((DEFAULT_A, DEFAULT_C));
    Some(Lcg { seed, a, c })
}

/// The `(multiplier, increment)` of the LCG update `ldloc state; ldc a; mul; ldc
/// c; add; stloc state`, when the loop has that exact shape.
fn recover_lcg_recurrence(instrs: &[Instruction], state: u16) -> Option<(u32, u32)> {
    instrs.windows(6).find_map(|w| {
        let (Some(Const::I4(a)), Some(Const::I4(c))) = (w[1].const_value(), w[3].const_value())
        else {
            return None;
        };
        (loaded_local(&w[0]) == Some(state)
            && w[2].opcode == OpCode::Mul
            && w[4].opcode == OpCode::Add
            && stored_local(&w[5]) == Some(state))
        .then_some((a as u32, c as u32))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use hao::dotnet::il::Emitter;
    use hao::dotnet::signature::TypeSig;

    /// `state = seed; … (state >> 24) …; state = state * a + c;`
    fn decrypt_loop(seed: i32, recurrence: Option<(i32, i32)>) -> Vec<Instruction> {
        Emitter::build(|e| {
            let state = e.declare_local(TypeSig::INT32);
            e.ldc_i4(seed).stloc(state);
            e.ldloc(state).ldc_i4(24).op(OpCode::Shr_Un).pop();
            if let Some((a, c)) = recurrence {
                e.ldloc(state).ldc_i4(a).op(OpCode::Mul);
                e.ldc_i4(c).op(OpCode::Add).stloc(state);
            }
            e.ret();
        })
        .instructions
    }

    #[test]
    fn seed_and_recurrence_are_read_from_the_loop() {
        let lcg = recover_lcg(&decrypt_loop(77, Some((5, 9)))).unwrap();
        assert_eq!((lcg.seed, lcg.a, lcg.c), (77, 5, 9));
    }

    #[test]
    fn an_unreadable_recurrence_falls_back_to_the_default() {
        let lcg = recover_lcg(&decrypt_loop(77, None)).unwrap();
        assert_eq!((lcg.seed, lcg.a, lcg.c), (77, DEFAULT_A, DEFAULT_C));
    }

    #[test]
    fn code_without_a_keystream_byte_has_no_lcg() {
        let plain = Emitter::build(|e| {
            e.ldc_i4(1).pop().ret();
        });
        assert!(recover_lcg(&plain.instructions).is_none());
    }

    #[test]
    fn decrypting_twice_gives_the_input_back() {
        let lcg = Lcg {
            seed: 123,
            a: DEFAULT_A,
            c: DEFAULT_C,
        };
        let plain = b"keystream".to_vec();
        let encrypted = lcg.decrypt(&plain);
        assert_ne!(encrypted, plain);
        assert_eq!(lcg.decrypt(&encrypted), plain);
    }
}
