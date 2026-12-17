//! `System.Text` intrinsics (`Encoding` and `StringBuilder`).

use hao::dotnet::il::Instruction;
use hao::prelude::well_known::{
    AppendInterpolatedStringHandlerMethod, DefaultInterpolatedStringHandlerMethod, EncodingMethod,
    StringBuilderMethod,
};

use crate::emul::Emulator;
use crate::value::{TextEncoding, Value};

use super::member_param_count;

mod builder;
mod interp;

pub(crate) use builder::{is_stringbuilder_ctor, newobj_stringbuilder};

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
    /// `StringBuilder.Insert(int, string)`.
    SbInsert,
    /// `StringBuilder.Clear()`.
    SbClear,
    /// `StringBuilder.ToString()`.
    SbToString,
    /// `StringBuilder.AppendInterpolatedStringHandler..ctor(int, int, StringBuilder)`:
    /// a handler that forwards into the given builder.
    InterpNewBuilder,
    /// `DefaultInterpolatedStringHandler..ctor(int, int, ..)`: a handler that
    /// accumulates its own string (interpolation whose result is a `string`).
    InterpNewOwned,
    /// Either handler's `AppendLiteral(string)`.
    InterpAppendLiteral,
    /// Either handler's `AppendFormatted(...)`.
    InterpAppendFormatted,
    /// `DefaultInterpolatedStringHandler.ToStringAndClear() -> string`.
    InterpToString,
}

/// Recognizes the nested `StringBuilder/AppendInterpolatedStringHandler` methods —
/// C#'s lowering of `sb.Append($"..{x}..")`, which forwards into the target
/// `StringBuilder` captured by the ctor. The lowering's final
/// `StringBuilder.Append(ref handler)` sink is handled as a no-op in [`sb_append`].
/// Recognition is keyed on the well-known catalog (the nested type is in hao's
/// vocabulary), not on method-name strings.
pub(super) fn recognize_interp_nested(m: AppendInterpolatedStringHandlerMethod) -> Option<Op> {
    use AppendInterpolatedStringHandlerMethod as M;
    match m {
        M::New => Some(Op::InterpNewBuilder),
        M::AppendLiteral => Some(Op::InterpAppendLiteral),
        // Both the `object` and generic `<T>` overloads append; apply disambiguates.
        M::AppendFormatted | M::AppendFormattedT => Some(Op::InterpAppendFormatted),
    }
}

/// Recognizes the flat `DefaultInterpolatedStringHandler` methods — C#'s lowering
/// of a standalone `$"..{x}.."` whose result is a `string`: the handler
/// accumulates its own text and ends in `ToStringAndClear`. Keyed on the
/// well-known catalog.
pub(super) fn recognize_interp_flat(m: DefaultInterpolatedStringHandlerMethod) -> Option<Op> {
    use DefaultInterpolatedStringHandlerMethod as M;
    match m {
        M::New => Some(Op::InterpNewOwned),
        M::AppendLiteral => Some(Op::InterpAppendLiteral),
        M::AppendFormatted | M::AppendFormattedT => Some(Op::InterpAppendFormatted),
        M::ToStringAndClear => Some(Op::InterpToString),
    }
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
        S::InsertStr => Some(Op::SbInsert),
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
            emu.push(Value::byte_array(&bytes));
        }
        Op::SbAppend => builder::append(emu, insn)?,
        Op::SbAppendLine => builder::append_line(emu, insn)?,
        Op::SbInsert => builder::insert(emu)?,
        Op::SbClear => builder::clear(emu)?,
        Op::SbToString => builder::to_string(emu)?,
        Op::InterpNewBuilder => interp::new_builder(emu)?,
        Op::InterpNewOwned => interp::new_owned(emu, insn)?,
        Op::InterpAppendLiteral => interp::append_literal(emu)?,
        Op::InterpAppendFormatted => interp::append_formatted(emu, insn)?,
        Op::InterpToString => interp::to_string(emu)?,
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
