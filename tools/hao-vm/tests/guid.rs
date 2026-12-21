//! `Guid` values: constructors, formats, parsing, comparison and hashing
//! give what .NET 9 gives, and `NewGuid` asks the environment.

mod common_structs;

use common_structs::{thrown, Fixture};
use hao::dotnet::il::{Emitter, OpCode};
use hao::prelude::well_known::{GuidField, GuidMethod as G, SystemType, WellKnownField};
use hao::prelude::*;
use hao_vm::{BclValue, EnvProvider, Value, VmError};

/// The bytes .NET's `new Guid(byte[])` was measured with.
const BYTES: [u8; 16] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 0xF0];
const DASHED: &str = "04030201-0605-0807-090a-0b0c0d0e0ff0";

/// Pushes a fresh `byte[]` holding `bytes`.
fn push_bytes(f: &mut Fixture, e: &mut Emitter, bytes: &[u8]) {
    let byte = f.token_of(SystemType::Byte);
    let array = e.declare_local(TypeSig::SzArray(Box::new(TypeSig::BYTE)));
    e.ldc_i4(bytes.len() as i32).newarr(byte).stloc(array);
    for (index, &value) in bytes.iter().enumerate() {
        e.ldloc(array)
            .ldc_i4(index as i32)
            .ldc_i4(value.into())
            .op(OpCode::Stelem_I1);
    }
    e.ldloc(array);
}

/// Pushes `new Guid(BYTES)`.
fn push_guid(f: &mut Fixture, e: &mut Emitter) {
    let ctor = f.method(G::CtorBytes);
    push_bytes(f, e, &BYTES);
    e.newobj(ctor);
}

/// Stores the GUID on the stack in a local and pushes its address, for an
/// instance call.
fn as_receiver(f: &mut Fixture, e: &mut Emitter) {
    let guid = f.ty(SystemType::Guid);
    let local = e.declare_local(guid);
    e.stloc(local).ldloca(local);
}

fn text(value: Result<Value, VmError>) -> String {
    match value {
        Ok(Value::Str(text)) => text.to_string().unwrap(),
        other => panic!("not a string: {other:?}"),
    }
}

#[test]
fn formats() {
    let mut f = Fixture::new();
    let cases = [
        (None, DASHED.to_owned()),
        (Some("D"), DASHED.to_owned()),
        (Some("N"), DASHED.replace('-', "")),
        (Some("B"), format!("{{{DASHED}}}")),
        (Some("P"), format!("({DASHED})")),
        (
            Some("X"),
            "{0x04030201,0x0605,0x0807,{0x09,0x0a,0x0b,0x0c,0x0d,0x0e,0x0f,0xf0}}".to_owned(),
        ),
    ];
    for (format, want) in cases {
        let value = f.run(TypeSig::STRING, |f, e| {
            push_guid(f, e);
            as_receiver(f, e);
            match format {
                Some(format) => {
                    let to_string = f.method(G::ToStringFormat);
                    e.ldstr(format).call(to_string);
                }
                None => {
                    let to_string = f.method(G::ToString);
                    e.call(to_string);
                }
            }
            e.ret();
        });
        assert_eq!(text(value), want, "{format:?}");
    }
    let value = f.run(TypeSig::STRING, |f, e| {
        let to_string = f.method(G::ToStringFormat);
        push_guid(f, e);
        as_receiver(f, e);
        e.ldstr("Q").call(to_string).ret();
    });
    assert_eq!(thrown(value), "System.FormatException");
}

#[test]
fn bytes_hash_and_constructors() {
    let mut f = Fixture::new();
    let value = f.run(TypeSig::SzArray(Box::new(TypeSig::BYTE)), |f, e| {
        let to_bytes = f.method(G::ToByteArray);
        push_guid(f, e);
        as_receiver(f, e);
        e.call(to_bytes).ret();
    });
    assert_eq!(
        value.ok().and_then(|bytes| bytes.as_bytes()),
        Some(BYTES.to_vec())
    );

    let value = f.run(TypeSig::INT32, |f, e| {
        let hash = f.method(G::GetHashCode);
        push_guid(f, e);
        as_receiver(f, e);
        e.call(hash).ret();
    });
    assert_eq!(value.ok(), Some(Value::I32(-268_435_456)));

    // new Guid(0x89ABCDEF, 0xF123, 0x4567, new byte[] { 1, …, 8 })
    let value = f.run(TypeSig::STRING, |f, e| {
        let ctor = f.method(G::CtorParts);
        e.ldc_i4(0x89AB_CDEF_u32 as i32)
            .ldc_i4(0xF123_u16 as i16 as i32)
            .ldc_i4(0x4567);
        push_bytes(f, e, &[1, 2, 3, 4, 5, 6, 7, 8]);
        e.newobj(ctor);
        let to_string = f.method(G::ToString);
        as_receiver(f, e);
        e.call(to_string).ret();
    });
    assert_eq!(text(value), "89abcdef-f123-4567-0102-030405060708");

    // new Guid(1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11), on a local's address.
    let value = f.run(TypeSig::STRING, |f, e| {
        let ctor = f.method(G::CtorPartsBytes);
        let to_string = f.method(G::ToString);
        let guid = f.ty(SystemType::Guid);
        let local = e.declare_local(guid);
        e.ldloca(local);
        for part in 1..=11 {
            e.ldc_i4(part);
        }
        e.call(ctor).ldloca(local).call(to_string).ret();
    });
    assert_eq!(text(value), "00000001-0002-0003-0405-060708090a0b");

    for length in [7, 15] {
        let value = f.run(TypeSig::STRING, |f, e| {
            if length == 7 {
                let ctor = f.method(G::CtorParts);
                e.ldc_i4(1).ldc_i4(2).ldc_i4(3);
                push_bytes(f, e, &[0; 7]);
                e.newobj(ctor);
            } else {
                let ctor = f.method(G::CtorBytes);
                push_bytes(f, e, &[0; 15]);
                e.newobj(ctor);
            }
            e.op(OpCode::Pop).ldnull().ret();
        });
        assert_eq!(thrown(value), "System.ArgumentException", "{length} bytes");
    }
}

#[test]
fn parsing_takes_every_format() {
    let mut f = Fixture::new();
    let inputs = [
        DASHED.to_owned(),
        "0403020106050807090A0B0C0D0E0FF0".to_owned(),
        format!("  {{{DASHED}}} "),
        format!("({DASHED})"),
        "{0x04030201,0x0605,0x0807,{0x09,0x0a,0x0b,0x0c,0x0d,0x0e,0x0f,0xf0}}".to_owned(),
    ];
    for input in inputs {
        let value = f.run(TypeSig::BOOL, |f, e| {
            let parse = f.method(G::Parse);
            let equal = f.method(G::op_Equality);
            e.ldstr(&input).call(parse);
            push_guid(f, e);
            e.call(equal).ret();
        });
        assert_eq!(value.ok(), Some(Value::I32(1)), "{input}");
    }
    let bad = [
        (
            Some("04030201-0605-0807-090a-0b0c0d0e0ff"),
            "System.FormatException",
        ),
        (
            Some("{04030201-0605-0807-090a-0b0c0d0e0ff0)"),
            "System.FormatException",
        ),
        (None, "System.ArgumentNullException"),
    ];
    for (input, exception) in bad {
        let value = f.run(TypeSig::BOOL, |f, e| {
            let parse = f.method(G::Parse);
            match input {
                Some(input) => e.ldstr(input),
                None => e.ldnull(),
            };
            e.call(parse).op(OpCode::Pop).ldc_i4(0).ret();
        });
        assert_eq!(thrown(value), exception, "{input:?}");
    }
    // Guid.TryParse writes its out argument, Guid.Empty on failure.
    for (input, want) in [
        (DASHED, DASHED),
        ("x", "00000000-0000-0000-0000-000000000000"),
    ] {
        let value = f.run(TypeSig::STRING, |f, e| {
            let try_parse = f.method(G::TryParse);
            let to_string = f.method(G::ToString);
            let guid = f.ty(SystemType::Guid);
            let local = e.declare_local(guid);
            e.ldstr(input).ldloca(local).call(try_parse).op(OpCode::Pop);
            e.ldloca(local).call(to_string).ret();
        });
        assert_eq!(text(value), want, "{input}");
    }
}

#[test]
fn comparison_reads_the_groups_unsigned() {
    let mut f = Fixture::new();
    // (0x80000000, 0, 0) against (1, 0, 0); (0, 0, 0x8000) against (0, 0, 1);
    // the last byte 1 against 2.
    let cases = [
        ([0x8000_0000_u32 as i32, 0, 0, 0], [1, 0, 0, 0], 1),
        ([0, 0, 0x8000, 0], [0, 0, 1, 0], 1),
        ([0, 0, 0, 1], [0, 0, 0, 2], -1),
        ([5, 6, 7, 8], [5, 6, 7, 8], 0),
    ];
    for (left, right, want) in cases {
        let value = f.run(TypeSig::INT32, |f, e| {
            let ctor = f.method(G::CtorPartsBytes);
            let compare = f.method(G::CompareTo);
            for (index, parts) in [left, right].into_iter().enumerate() {
                e.ldc_i4(parts[0]).ldc_i4(parts[1]).ldc_i4(parts[2]);
                for _ in 0..7 {
                    e.ldc_i4(0);
                }
                e.ldc_i4(parts[3]).newobj(ctor.clone());
                if index == 0 {
                    as_receiver(f, e);
                }
            }
            e.call(compare).ret();
        });
        assert_eq!(value.ok(), Some(Value::I32(want)), "{left:?} {right:?}");
    }
    // A boxed GUID equals the same GUID, and Guid.Empty is all zeros.
    let value = f.run(TypeSig::BOOL, |f, e| {
        let equals = f.method(G::EqualsObject);
        let ty = f.token_of(SystemType::Guid);
        push_guid(f, e);
        as_receiver(f, e);
        push_guid(f, e);
        e.box_(ty).call(equals).ret();
    });
    assert_eq!(value.ok(), Some(Value::I32(1)));
    let value = f.run(TypeSig::STRING, |f, e| {
        let empty = f.field(WellKnownField::Guid(GuidField::Empty));
        let to_string = f.method(G::ToString);
        e.ldsfld(empty);
        as_receiver(f, e);
        e.call(to_string).ret();
    });
    assert_eq!(text(value), "00000000-0000-0000-0000-000000000000");
}

#[test]
fn new_guid_counts_up_by_default() {
    let mut f = Fixture::new();
    // Guid.NewGuid().ToString() + Guid.NewGuid().ToString()
    let value = f.run(TypeSig::STRING, |f, e| {
        let new_guid = f.method(G::NewGuid);
        let to_string = f.method(G::ToString);
        let concat = f.method(hao::prelude::well_known::StringMethod::Concat2);
        for _ in 0..2 {
            e.call(new_guid.clone());
            as_receiver(f, e);
            e.call(to_string.clone());
        }
        e.call(concat).ret();
    });
    assert_eq!(
        text(value),
        "00000000-0000-4000-8000-00000000000100000000-0000-4000-8000-000000000002"
    );
}

struct FixedGuids;

impl EnvProvider for FixedGuids {
    fn new_guid(&self, sequence: u64) -> [u8; 16] {
        [sequence as u8 + 0xA0; 16]
    }
}

#[test]
fn new_guid_is_the_environment_s() {
    let mut f = Fixture::new();
    let guid = f.ty(SystemType::Guid);
    let value = f.run_in(&FixedGuids, guid, |f, e| {
        let new_guid = f.method(G::NewGuid);
        e.call(new_guid.clone())
            .op(OpCode::Pop)
            .call(new_guid)
            .ret();
    });
    assert_eq!(value.ok(), Some(Value::Bcl(BclValue::Guid([0xA1; 16]))));
}
