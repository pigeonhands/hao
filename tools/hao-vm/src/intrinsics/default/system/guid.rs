//! `System.Guid`, held as [`BclValue::Guid`]: 16 bytes in `ToByteArray`'s
//! order, whose first three groups are little-endian integers. Its
//! constructors, `Parse`/`TryParse` and `ToString` in the `D`, `N`, `B`, `P`
//! and `X` formats, comparison and hashing, as .NET 9 gives them. `NewGuid`
//! asks the [`EnvProvider`](crate::EnvProvider), with the run's count of
//! GUIDs made so far.

use std::cmp::Ordering;

use hao::prelude::well_known::{GuidMethod, SystemType};

use crate::emul::Emulator;
use crate::intrinsics::{Intrinsic, IntrinsicCall};
use crate::value::Value;
use crate::{BclValue, EnvProvider};

use super::super::{pop_deref, write_ref};
use super::value_struct::{boolean, run, string, Shape};

type Bytes = [u8; 16];

fn guid(value: &Value) -> Option<Bytes> {
    match value {
        Value::Bcl(BclValue::Guid(bytes)) => Some(*bytes),
        _ => None,
    }
}

fn value(bytes: Bytes) -> Value {
    Value::Bcl(BclValue::Guid(bytes))
}

/// The three integer groups and the eight bytes after them.
fn groups(bytes: &Bytes) -> (u32, u16, u16, [u8; 8]) {
    let mut rest = [0; 8];
    rest.copy_from_slice(&bytes[8..]);
    (
        u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
        u16::from_le_bytes([bytes[4], bytes[5]]),
        u16::from_le_bytes([bytes[6], bytes[7]]),
        rest,
    )
}

fn from_groups(a: u32, b: u16, c: u16, rest: [u8; 8]) -> Bytes {
    let mut bytes = [0; 16];
    bytes[..4].copy_from_slice(&a.to_le_bytes());
    bytes[4..6].copy_from_slice(&b.to_le_bytes());
    bytes[6..8].copy_from_slice(&c.to_le_bytes());
    bytes[8..].copy_from_slice(&rest);
    bytes
}

/// `ToString(format)`; `None` for a format .NET rejects.
fn format(bytes: &Bytes, format: Option<&str>) -> Option<String> {
    let (a, b, c, rest) = groups(bytes);
    let tail: String = rest[2..].iter().map(|byte| format!("{byte:02x}")).collect();
    let dashed = format!(
        "{a:08x}-{b:04x}-{c:04x}-{:02x}{:02x}-{tail}",
        rest[0], rest[1]
    );
    Some(match format.unwrap_or("") {
        "" | "D" | "d" => dashed,
        "N" | "n" => dashed.replace('-', ""),
        "B" | "b" => format!("{{{dashed}}}"),
        "P" | "p" => format!("({dashed})"),
        "X" | "x" => {
            let bytes: Vec<String> = rest.iter().map(|byte| format!("0x{byte:02x}")).collect();
            format!("{{0x{a:08x},0x{b:04x},0x{c:04x},{{{}}}}}", bytes.join(","))
        }
        _ => return None,
    })
}

/// The `D` format, as `ToString()` and string concatenation write it.
pub(super) fn render(bytes: &Bytes) -> String {
    format(bytes, None).unwrap_or_default()
}

/// `count` hex digits as a number, exactly that many.
fn hex(text: &str, count: usize) -> Option<u64> {
    (text.len() == count && text.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| u64::from_str_radix(text, 16).ok())
        .flatten()
}

/// `Guid.Parse`: any of the `D`, `N`, `B`, `P` and `X` forms, white space
/// around it ignored. `None` where .NET throws `FormatException`.
fn parse(text: &str) -> Option<Bytes> {
    let text = text.trim();
    let dashed = |inner: &str| -> Option<Bytes> {
        let parts: Vec<&str> = inner.split('-').collect();
        let [a, b, c, d, e] = parts.as_slice() else {
            return None;
        };
        let (d, e) = (hex(d, 4)?, hex(e, 12)?);
        let mut rest = [0; 8];
        rest[..2].copy_from_slice(&(d as u16).to_be_bytes());
        rest[2..].copy_from_slice(&e.to_be_bytes()[2..]);
        Some(from_groups(
            hex(a, 8)? as u32,
            hex(b, 4)? as u16,
            hex(c, 4)? as u16,
            rest,
        ))
    };
    if let Some(inner) = text.strip_prefix('{').and_then(|t| t.strip_suffix('}')) {
        if inner.starts_with("0x") || inner.starts_with("0X") {
            return parse_x(inner);
        }
        return dashed(inner);
    }
    if let Some(inner) = text.strip_prefix('(').and_then(|t| t.strip_suffix(')')) {
        return dashed(inner);
    }
    if text.len() == 32 {
        let mut bytes = [0; 16];
        let (a, b, c) = (
            hex(&text[..8], 8)?,
            hex(&text[8..12], 4)?,
            hex(&text[12..16], 4)?,
        );
        let mut rest = [0; 8];
        for (index, byte) in rest.iter_mut().enumerate() {
            *byte = hex(&text[16 + index * 2..18 + index * 2], 2)? as u8;
        }
        bytes.copy_from_slice(&from_groups(a as u32, b as u16, c as u16, rest));
        return Some(bytes);
    }
    dashed(text)
}

/// The `X` form inside its outer braces:
/// `0xaaaaaaaa,0xbbbb,0xcccc,{0xdd,…,0xkk}`, with up to as many digits.
fn parse_x(inner: &str) -> Option<Bytes> {
    let inner: String = inner.chars().filter(|c| !c.is_whitespace()).collect();
    let (head, rest) = inner.split_once(",{")?;
    let rest = rest.strip_suffix('}')?;
    let number = |part: &str, most: usize| -> Option<u64> {
        let digits = part
            .strip_prefix("0x")
            .or_else(|| part.strip_prefix("0X"))?;
        (1..=most)
            .contains(&digits.len())
            .then(|| u64::from_str_radix(digits, 16).ok())
            .flatten()
    };
    let head: Vec<&str> = head.split(',').collect();
    let [a, b, c] = head.as_slice() else {
        return None;
    };
    let tail: Vec<&str> = rest.split(',').collect();
    if tail.len() != 8 {
        return None;
    }
    let mut bytes = [0; 8];
    for (byte, part) in bytes.iter_mut().zip(tail) {
        *byte = number(part, 2)? as u8;
    }
    Some(from_groups(
        number(a, 8)? as u32,
        number(b, 4)? as u16,
        number(c, 4)? as u16,
        bytes,
    ))
}

/// .NET's order: the groups as unsigned numbers, then the bytes.
fn compare(left: &Bytes, right: &Bytes) -> Ordering {
    groups(left).cmp(&groups(right))
}

/// `GetHashCode`: the four little-endian words xored.
fn hash(bytes: &Bytes) -> i32 {
    bytes
        .chunks(4)
        .map(|word| i32::from_le_bytes([word[0], word[1], word[2], word[3]]))
        .fold(0, |hash, word| hash ^ word)
}

/// A `byte[]` argument of exactly `length` bytes: `ArgumentNullException`
/// for `null`, `ArgumentException` for another length.
fn bytes_of(value: &Value, length: usize) -> Option<Result<Vec<u8>, SystemType>> {
    Some(match value {
        Value::Null => Err(SystemType::ArgumentNullException),
        array @ Value::Array(_) => {
            let bytes = array.as_bytes()?;
            if bytes.len() == length {
                Ok(bytes)
            } else {
                Err(SystemType::ArgumentException)
            }
        }
        _ => return None,
    })
}

/// A `Guid` member; `newobj` says a constructor runs as `newobj`.
pub(super) fn call(method: GuidMethod, emu: &mut Emulator, newobj: bool) -> Option<Intrinsic> {
    use GuidMethod as M;
    match method {
        M::TryParse => return try_parse(emu),
        M::NewGuid => unreachable!("NewGuid needs the run: see new_guid"),
        _ => {}
    }
    let shape = Shape {
        params: method.param_count() as usize,
        instance: method.is_instance(),
        constructor: method.method_name() == ".ctor",
        newobj,
    };
    run(emu, shape, |this, args| {
        let own = || guid(this?);
        let arg = |index: usize| guid(args.get(index)?);
        let int = |index: usize| args.get(index)?.as_i64();
        Some(match method {
            M::CtorString | M::Parse => match string(args.first()?)? {
                None => Err(SystemType::ArgumentNullException),
                Some(text) => parse(&text).map(value).ok_or(SystemType::FormatException),
            },
            M::CtorBytes => bytes_of(args.first()?, 16)?.map(|bytes| {
                let mut guid = [0; 16];
                guid.copy_from_slice(&bytes);
                value(guid)
            }),
            M::CtorParts => {
                let (a, b, c) = (int(0)? as u32, int(1)? as u16, int(2)? as u16);
                bytes_of(args.get(3)?, 8)?.map(|bytes| {
                    let mut rest = [0; 8];
                    rest.copy_from_slice(&bytes);
                    value(from_groups(a, b, c, rest))
                })
            }
            M::CtorPartsBytes => {
                let mut rest = [0; 8];
                for (index, byte) in rest.iter_mut().enumerate() {
                    *byte = int(3 + index)? as u8;
                }
                Ok(value(from_groups(
                    int(0)? as u32,
                    int(1)? as u16,
                    int(2)? as u16,
                    rest,
                )))
            }
            M::ToByteArray => Ok(Value::byte_array(&own()?)),
            M::op_Equality => boolean(arg(0)? == arg(1)?),
            M::op_Inequality => boolean(arg(0)? != arg(1)?),
            M::Equals => boolean(own()? == arg(0)?),
            M::EqualsObject => match args.first()? {
                Value::Boxed(boxed) => boolean(guid(&boxed.value) == Some(own()?)),
                Value::Null | Value::Object(_) | Value::Str(_) | Value::Array(_) => boolean(false),
                _ => return None,
            },
            M::CompareTo => Ok(Value::I32(compare(&own()?, &arg(0)?) as i32)),
            M::CompareToObject => match args.first()? {
                Value::Null => Ok(Value::I32(1)),
                Value::Boxed(boxed) => match guid(&boxed.value) {
                    Some(other) => Ok(Value::I32(compare(&own()?, &other) as i32)),
                    None => Err(SystemType::ArgumentException),
                },
                _ => Err(SystemType::ArgumentException),
            },
            M::GetHashCode => Ok(Value::I32(hash(&own()?))),
            M::ToString => Ok(Value::Str(render(&own()?).into())),
            M::ToStringFormat => match format(&own()?, string(args.first()?)?.as_deref()) {
                Some(text) => Ok(Value::Str(text.into())),
                None => Err(SystemType::FormatException),
            },
            M::TryParse | M::NewGuid => unreachable!("handled before"),
        })
    })
}

/// `Guid.TryParse(text, out result)`: writes the GUID, or `Guid.Empty`, and
/// answers whether the text was one.
fn try_parse(emu: &mut Emulator) -> Option<Intrinsic> {
    let out = emu.pop();
    let (parsed, written) = match pop_deref(emu) {
        Value::Str(text) => match parse(&text.to_string()?) {
            Some(bytes) => (Value::I32(1), value(bytes)),
            None => (Value::I32(0), value([0; 16])),
        },
        Value::Null => (Value::I32(0), value([0; 16])),
        Value::Unknown => (Value::Unknown, Value::Unknown),
        _ => return None,
    };
    write_ref(emu, &out, written)?;
    Some(Intrinsic::Value(parsed))
}

/// `Guid.NewGuid()`: the environment's GUID for this run's next sequence
/// number. Outside a run there is no sequence, and the GUID isn't known.
pub(crate) fn new_guid(call: &mut IntrinsicCall<'_>, env: &dyn EnvProvider) -> Intrinsic {
    match call.next_guid_sequence() {
        Some(sequence) => Intrinsic::Value(value(env.new_guid(sequence))),
        None => Intrinsic::Value(Value::Unknown),
    }
}
