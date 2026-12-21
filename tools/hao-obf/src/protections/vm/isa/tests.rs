use super::*;

/// A representative instruction of every kind — one tag per operand shape and
/// every nullary op — so the round-trip exercises the full tag table.
fn sample() -> Vec<VmInstr> {
    vec![
        VmInstr::Nop,
        VmInstr::Pop,
        VmInstr::Dup,
        VmInstr::LdNull,
        VmInstr::LdcI4(-123456),
        VmInstr::LdcI8(-9_000_000_000),
        VmInstr::LdcR4(0x3fc0_0000u32 as i32), // 1.5f bits
        VmInstr::LdcR8(0x4010_0000_0000_0000u64 as i64), // 4.0 bits
        VmInstr::Ldarg(1),
        VmInstr::Starg(2),
        VmInstr::Ldloc(3),
        VmInstr::Stloc(4),
        VmInstr::Add,
        VmInstr::Sub,
        VmInstr::Mul,
        VmInstr::Div,
        VmInstr::DivUn,
        VmInstr::Rem,
        VmInstr::RemUn,
        VmInstr::And,
        VmInstr::Or,
        VmInstr::Xor,
        VmInstr::Shl,
        VmInstr::Shr,
        VmInstr::ShrUn,
        VmInstr::Neg,
        VmInstr::Not,
        VmInstr::ConvI4,
        VmInstr::ConvI8,
        VmInstr::ConvU4,
        VmInstr::ConvU8,
        VmInstr::ConvU1,
        VmInstr::ConvU2,
        VmInstr::ConvR4,
        VmInstr::ConvR8,
        VmInstr::ConvRUn,
        VmInstr::Ceq,
        VmInstr::Cgt,
        VmInstr::CgtUn,
        VmInstr::Clt,
        VmInstr::CltUn,
        VmInstr::Br(10),
        VmInstr::Brtrue(11),
        VmInstr::Brfalse(12),
        VmInstr::Beq(13),
        VmInstr::BneUn(14),
        VmInstr::Bge(15),
        VmInstr::BgeUn(16),
        VmInstr::Bgt(17),
        VmInstr::BgtUn(18),
        VmInstr::Ble(19),
        VmInstr::BleUn(20),
        VmInstr::Blt(21),
        VmInstr::BltUn(22),
        VmInstr::Switch(vec![100, 200, 300]),
        VmInstr::Call {
            method: 5,
            argc: 2,
            flags: call_flags::HAS_THIS | call_flags::PUSH_RESULT,
        },
        VmInstr::Ldfld(6),
        VmInstr::Stfld(10),
        VmInstr::Ldsfld(8),
        VmInstr::Stsfld(9),
        VmInstr::Ldstr(7),
        VmInstr::Ret,
    ]
}

#[test]
fn encode_decode_round_trips_every_instruction() {
    let instrs = sample();
    let mut bytes = Vec::new();
    for i in &instrs {
        i.encode(&mut bytes);
    }
    let decoded: Vec<VmInstr> = decode_all(&bytes)
        .unwrap()
        .into_iter()
        .map(|(_, i)| i)
        .collect();
    assert_eq!(decoded, instrs);
}

#[test]
fn decode_all_reports_offsets() {
    let mut bytes = Vec::new();
    VmInstr::Nop.encode(&mut bytes); // 1 byte  @0
    VmInstr::LdcI4(7).encode(&mut bytes); // 5 bytes @1
    VmInstr::Ret.encode(&mut bytes); // 1 byte  @6
    let decoded = decode_all(&bytes).unwrap();
    let offsets: Vec<u32> = decoded.iter().map(|(at, _)| *at).collect();
    assert_eq!(offsets, vec![0, 1, 6]);
}

#[test]
fn truncated_operand_is_an_error() {
    // LDC_I4 tag with only two of its four operand bytes.
    let bytes = [tag::LDC_I4, 0x01, 0x02];
    assert_eq!(decode_all(&bytes), Err(IsaError::Truncated));
}

#[test]
fn unknown_tag_is_an_error() {
    let bytes = [0xAAu8];
    assert_eq!(decode_all(&bytes), Err(IsaError::BadTag(0xAA)));
}

/// A reversed-alphabet permutation: the blob's tag bytes differ from the
/// canonical encoding, yet `decode_with` recovers every instruction.
#[test]
fn tag_permutation_round_trips() {
    let mut forward = [0u8; OPCODE_COUNT];
    for (i, slot) in forward.iter_mut().enumerate() {
        *slot = (OPCODE_COUNT - 1 - i) as u8;
    }
    let perm = TagPermutation::new(forward);

    let instrs = sample();
    let mut permuted = Vec::new();
    let mut plain = Vec::new();
    let plain_cipher = OperandCipher::identity();
    for i in &instrs {
        i.encode_with(&mut permuted, &perm, &plain_cipher);
        i.encode(&mut plain);
    }
    // The permuted stream is genuinely different (tags remapped)...
    assert_ne!(
        permuted, plain,
        "a non-identity permutation changes the bytes"
    );
    // ...but decodes back to exactly the same instructions.
    let decoded: Vec<VmInstr> = decode_all_with(&permuted, &perm)
        .unwrap()
        .into_iter()
        .map(|(_, i)| i)
        .collect();
    assert_eq!(decoded, instrs);
}

#[test]
fn identity_tag_and_cipher_match_plain_encoding() {
    let perm = TagPermutation::identity();
    let cipher = OperandCipher::identity();
    let instrs = sample();
    let (mut a, mut b) = (Vec::new(), Vec::new());
    for i in &instrs {
        i.encode_with(&mut a, &perm, &cipher);
        i.encode(&mut b);
    }
    assert_eq!(a, b);
}

/// A non-zero operand cipher (with the identity tag map, to isolate the
/// operand axis): the enciphered stream differs from the plain one, yet
/// XORing the same keys back recovers every operand — exactly the inverse
/// the interpreter's `ReadU16`/`ReadI4`/`ReadI8` helpers apply at run time.
///
/// `Switch` is excluded here: its count is ciphered too (see
/// [`switch_count_and_targets_are_ciphered`]), which makes the stream
/// deliberately *not* walkable by the generic structural decoder without the
/// key — so it is checked at the byte level instead.
#[test]
fn operand_cipher_round_trips() {
    let perm = TagPermutation::identity();
    let cipher = OperandCipher {
        u16_key: 0xBEEF,
        i32_key: 0x1234_5678,
        i64_key: -0x0123_4567_89AB_CDEF,
    };

    let instrs: Vec<VmInstr> = sample()
        .into_iter()
        .filter(|i| !matches!(i, VmInstr::Switch(_)))
        .collect();
    let mut ciphered = Vec::new();
    let mut plain = Vec::new();
    for i in &instrs {
        i.encode_with(&mut ciphered, &perm, &cipher);
        i.encode(&mut plain);
    }
    // Enciphering genuinely changes the bytes (the sample has rich operands).
    assert_ne!(
        ciphered, plain,
        "a non-zero cipher changes the operand bytes"
    );

    // Decode the ciphered stream, then XOR each operand's key back and
    // confirm we land on the originals.
    let decoded: Vec<VmInstr> = decode_all_with(&ciphered, &perm)
        .unwrap()
        .into_iter()
        .map(|(_, i)| cipher.apply(&i))
        .collect();
    assert_eq!(decoded, instrs);
}

/// The `switch` count *and* every table entry are XORed with the 32-bit key,
/// so the interpreter's `ReadI4` (which ciphers uniformly) inverts the count
/// just like a target. Checked at the byte level because a ciphered count
/// makes the stream unwalkable by the generic decoder.
#[test]
fn switch_count_and_targets_are_ciphered() {
    let perm = TagPermutation::identity();
    let cipher = OperandCipher {
        u16_key: 0,
        i32_key: 0x0BAD_F00D,
        i64_key: 0,
    };
    let k = cipher.i32_key as u32;

    let targets = [100u32, 200, 300];
    let mut got = Vec::new();
    VmInstr::Switch(targets.to_vec()).encode_with(&mut got, &perm, &cipher);

    let mut want = vec![tag::SWITCH];
    want.extend_from_slice(&((targets.len() as u32) ^ k).to_le_bytes());
    for t in targets {
        want.extend_from_slice(&(t ^ k).to_le_bytes());
    }
    assert_eq!(got, want);
}
