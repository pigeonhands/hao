//! `System.Text` intrinsics (`Encoding` and `StringBuilder`).

use hao::dotnet::il::{Instruction, Operand};
use hao::dotnet::signature::TypeSig;
use hao::prelude::well_known::{EncodingMethod, StringBuilderMethod, WellKnownMethod};

use crate::emul::Emulator;
use crate::value::{Native, NativeObject, TextEncoding, Value};

use super::{first_param_is, member_param_count};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Op {
    /// An `Encoding` property getter (`get_UTF8`/`get_Unicode`/`get_ASCII`).
    Encoding(TextEncoding),
    /// `Encoding.GetString(byte[])` or `GetString(byte[], int, int)`.
    GetString,
    /// `Encoding.GetBytes(string)`.
    GetBytes,
    /// `StringBuilder.Append(...)` — overload chosen at apply time.
    SbAppend,
    /// `StringBuilder.AppendLine(string)`.
    SbAppendLine,
    /// `StringBuilder.Clear()`.
    SbClear,
    /// `StringBuilder.ToString()`.
    SbToString,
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

pub(super) fn recognize_sb(m: StringBuilderMethod) -> Option<Op> {
    use StringBuilderMethod as S;
    match m {
        // The Append overloads collapse by name; apply disambiguates by operand.
        S::AppendStr | S::AppendChar | S::AppendI32 | S::AppendObj => Some(Op::SbAppend),
        S::AppendLineStr => Some(Op::SbAppendLine),
        S::Clear => Some(Op::SbClear),
        S::ToString => Some(Op::SbToString),
        // The `.ctor`s are handled on the `newobj` path, not here.
        S::New | S::NewStr => None,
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
        Op::SbAppend => sb_append(emu, insn)?,
        Op::SbAppendLine => {
            // AppendLine() or AppendLine(string); "\n" is used for the newline
            // (this VM and the user's targets run on Linux).
            let text = if member_param_count(insn) >= 1 {
                match emu.pop() {
                    Value::Str(s) => s,
                    _ => return None,
                }
            } else {
                String::new()
            };
            let sb = pop_sb(emu)?;
            sb.with_mut::<StringBuilder, _>(|b| {
                b.text.push_str(&text);
                b.text.push('\n');
            })?;
            emu.push(Value::Native(sb)); // fluent: returns the same builder
        }
        Op::SbClear => {
            let sb = pop_sb(emu)?;
            sb.with_mut::<StringBuilder, _>(|b| b.text.clear())?;
            emu.push(Value::Native(sb));
        }
        Op::SbToString => {
            let sb = pop_sb(emu)?;
            let text = sb.with::<StringBuilder, _>(|b| b.text.clone())?;
            emu.push(Value::Str(text));
        }
    }
    Some(())
}

/// A modeled [`System.Text.StringBuilder`], holding its accumulated text.
#[derive(Debug, Default)]
pub struct StringBuilder {
    /// The text built so far.
    pub text: String,
}

impl NativeObject for StringBuilder {
    fn type_name(&self) -> &'static str {
        "StringBuilder"
    }
}

/// Pops a `StringBuilder` receiver, or `None` if the top isn't one.
fn pop_sb(emu: &mut Emulator) -> Option<Native> {
    match emu.pop() {
        Value::Native(n) => Some(n),
        _ => None,
    }
}

/// `StringBuilder.Append(x)`: pops the argument and the builder, appends the
/// argument's text form, and pushes the builder back (the call returns `this`).
/// The `Append` overloads collapse by name, so the argument is rendered from its
/// value — except `Append(char)` vs `Append(int)`, both one `I32` on the stack,
/// which are told apart by the declared parameter type.
fn sb_append(emu: &mut Emulator, insn: &Instruction) -> Option<()> {
    let arg = emu.pop();
    let sb = pop_sb(emu)?;
    let text = match arg {
        Value::Str(s) => s,
        Value::I32(n) if first_param_is(insn, &TypeSig::CHAR) => {
            char::from_u32(n as u32)?.to_string()
        }
        Value::I32(n) => n.to_string(),
        Value::I64(n) => n.to_string(),
        Value::F64(n) => n.to_string(),
        // Appending an unknown (or null) would silently corrupt the result, so
        // abandon the fold rather than build a wrong string.
        _ => return None,
    };
    sb.with_mut::<StringBuilder, _>(|b| b.text.push_str(&text))?;
    emu.push(Value::Native(sb));
    Some(())
}

/// Whether `insn` constructs a `StringBuilder` (`new StringBuilder()` or
/// `new StringBuilder(string)`). Like the `MemoryStream` ctors, the overloads
/// collapse by name, so both variants are matched and the argument count decides.
pub(crate) fn is_stringbuilder_ctor(insn: &Instruction) -> bool {
    use StringBuilderMethod as S;
    matches!(
        &insn.operand,
        Operand::Token(t) if matches!(
            t.well_known_method(),
            Some(WellKnownMethod::StringBuilder(S::New | S::NewStr))
        )
    )
}

/// Handles `newobj StringBuilder(..)`: `StringBuilder()` is empty;
/// `StringBuilder(string)` seeds the text; `StringBuilder(int)` (a capacity) is
/// an empty builder. Pushes the new builder.
pub(crate) fn newobj_stringbuilder(insn: &Instruction, emu: &mut Emulator) -> Option<()> {
    let text = if member_param_count(insn) >= 1 {
        match emu.pop() {
            Value::Str(s) => s,             // StringBuilder(string)
            Value::I32(_) => String::new(), // StringBuilder(int capacity)
            _ => return None,
        }
    } else {
        String::new()
    };
    emu.push(Value::Native(Native::new(StringBuilder { text })));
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
