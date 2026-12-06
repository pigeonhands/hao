//! `System.Text` intrinsics (`Encoding`).

use hao::dotnet::il::Instruction;
use hao::prelude::well_known::EncodingMethod;

use crate::emul::Emulator;
use crate::value::{TextEncoding, Value};

use super::member_param_count;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Op {
    /// An `Encoding` property getter (`get_UTF8`/`get_Unicode`/`get_ASCII`).
    Encoding(TextEncoding),
    /// `Encoding.GetString(byte[])` or `GetString(byte[], int, int)`.
    GetString,
    /// `Encoding.GetBytes(string)`.
    GetBytes,
}

pub(super) fn recognize(m: EncodingMethod) -> Option<Op> {
    use EncodingMethod as E;
    match m {
        E::GetUtf8 => Some(Op::Encoding(TextEncoding::Utf8)),
        E::GetUnicode => Some(Op::Encoding(TextEncoding::Utf16Le)),
        E::GetAscii => Some(Op::Encoding(TextEncoding::Ascii)),
        E::GetString | E::GetStringPart => Some(Op::GetString),
        E::GetBytes => Some(Op::GetBytes),
    }
}

pub(super) fn apply(op: Op, emu: &mut Emulator, insn: &Instruction) -> Option<()> {
    match op {
        Op::Encoding(scheme) => emu.push(Value::Encoding(scheme)),
        Op::GetString => {
            let s = get_string(emu, insn)?;
            emu.push(Value::Str(s));
        }
        Op::GetBytes => {
            // GetBytes(string): receiver is the Encoding, arg is the string.
            let text = match emu.pop() {
                Value::Str(s) => s,
                _ => return None,
            };
            let scheme = match emu.pop() {
                Value::Encoding(e) => e,
                _ => return None,
            };
            let bytes = scheme.encode(&text);
            emu.push(Value::Array(std::rc::Rc::new(std::cell::RefCell::new(
                bytes.iter().map(|&b| Value::I32(b as i32)).collect(),
            ))));
        }
    }
    Some(())
}

/// Evaluates an `Encoding.GetString` call: pops the (optional) `count`/`start`,
/// the byte array, and the `Encoding` receiver, and decodes the slice.
fn get_string(emu: &mut Emulator, insn: &Instruction) -> Option<String> {
    let has_range = member_param_count(insn) >= 3;
    let (start, count) = if has_range {
        let count = emu.pop().as_i32()?;
        let start = emu.pop().as_i32()?;
        (start, Some(count))
    } else {
        (0, None)
    };
    let array = emu.pop();
    let scheme = match emu.pop() {
        Value::Encoding(e) => e,
        _ => return None,
    };
    let bytes = array_bytes(&array)?;
    let start = usize::try_from(start).ok()?;
    let slice = match count {
        Some(c) => bytes.get(start..start + usize::try_from(c).ok()?)?,
        None => bytes.get(start..)?,
    };
    Some(scheme.decode(slice))
}

/// The low byte of each element of a byte array value.
fn array_bytes(value: &Value) -> Option<Vec<u8>> {
    match value {
        Value::Array(a) => Some(
            a.borrow()
                .iter()
                .map(|v| v.as_i32().unwrap_or(0) as u8)
                .collect(),
        ),
        _ => None,
    }
}
