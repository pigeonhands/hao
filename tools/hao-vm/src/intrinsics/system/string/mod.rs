//! `String`, including its `char[]` constructors.
//!
//! Indices and lengths count UTF-16 code units, as .NET's do. A result that
//! would split a surrogate pair bails, since a Rust `String` can't hold half of
//! one. Overloads share a catalog variant, so each call's own parameter types
//! pick its shape; a shape not handled (a span, a culture argument) bails.

use hao::dotnet::il::{Instruction, Operand};
use hao::dotnet::signature::TypeSig;
use hao::prelude::well_known::{StringMethod, WellKnownMethod};

use crate::emul::Emulator;
use crate::value::Value;

use super::super::render::render;
use super::super::{callee_sig, member_param_count};

mod edit;
mod format;
mod search;

pub(crate) use format::pop_format_call;
use search::Cmp;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Op {
    Concat,
    IsNullOrEmpty,
    IsNullOrWhiteSpace,
    Equals,
    NotEquals,
    CompareOrdinal,
    Length,
    Chars,
    Substring,
    ToUpper,
    ToLower,
    Intern,
    ToCharArray,
    Search(search::Search),
    Replace,
    Trim(edit::Side),
    Pad(edit::Side),
    Remove,
    Insert,
    Split,
    Join,
    Format,
}

pub(super) fn recognize(m: StringMethod) -> Option<Op> {
    use edit::Side;
    use search::Search;
    use StringMethod as S;
    Some(match m {
        S::Concat2
        | S::Concat3
        | S::Concat4
        | S::ConcatObj
        | S::ConcatObj2
        | S::ConcatStrings
        | S::ConcatObjects => Op::Concat,
        S::IsNullOrEmpty => Op::IsNullOrEmpty,
        S::IsNullOrWhiteSpace => Op::IsNullOrWhiteSpace,
        S::EqualsStr | S::EqualsStatic | S::EqualsComparison | S::OpEquality => Op::Equals,
        S::OpInequality => Op::NotEquals,
        S::CompareOrdinal => Op::CompareOrdinal,
        S::GetLength => Op::Length,
        S::GetChars => Op::Chars,
        S::SubstringI32 | S::SubstringLen => Op::Substring,
        S::ToUpper | S::ToUpperInv => Op::ToUpper,
        S::ToLower | S::ToLowerInv => Op::ToLower,
        S::Intern => Op::Intern,
        S::ToCharArray | S::ToCharArrayRange => Op::ToCharArray,
        S::IndexOfStr
        | S::IndexOfChar
        | S::IndexOfCharFrom
        | S::IndexOfStrFrom
        | S::IndexOfStrComparison => Op::Search(Search::IndexOf),
        S::LastIndexOfStr | S::LastIndexOfChar => Op::Search(Search::LastIndexOf),
        S::StartsWith | S::StartsWithChar | S::StartsWithComparison => {
            Op::Search(Search::StartsWith)
        }
        S::EndsWith | S::EndsWithChar | S::EndsWithComparison => Op::Search(Search::EndsWith),
        S::ContainsStr | S::ContainsChar | S::ContainsComparison => Op::Search(Search::Contains),
        S::ReplaceStr | S::ReplaceChar => Op::Replace,
        S::Trim | S::TrimChar | S::TrimChars => Op::Trim(Side::Both),
        S::TrimStart | S::TrimStartChar | S::TrimStartChars => Op::Trim(Side::Start),
        S::TrimEnd | S::TrimEndChar | S::TrimEndChars => Op::Trim(Side::End),
        S::PadLeft | S::PadLeftChar => Op::Pad(Side::Start),
        S::PadRight | S::PadRightChar => Op::Pad(Side::End),
        S::RemoveFrom | S::RemoveRange => Op::Remove,
        S::Insert => Op::Insert,
        S::SplitChars | S::SplitChar | S::SplitCharsOptions | S::SplitString | S::SplitStrings => {
            Op::Split
        }
        S::JoinStrings | S::JoinObjects | S::JoinCharStrings => Op::Join,
        S::FormatObj
        | S::FormatObj2
        | S::FormatObj3
        | S::FormatObjects
        | S::FormatProviderObjects => Op::Format,
        // The char[] ctors are handled on the `newobj` path (is_string_ctor).
        S::NewChars | S::NewCharsRange => return None,
    })
}

/// The UTF-16 code units of `s`.
pub(super) fn units(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

/// The string of `units`, or `None` if they split a surrogate pair.
pub(super) fn string_of(units: &[u16]) -> Option<String> {
    String::from_utf16(units).ok()
}

/// Pops a known, non-null string.
pub(crate) fn pop_str(emu: &mut Emulator) -> Option<String> {
    match emu.pop() {
        Value::Str(s) => Some(s),
        _ => None,
    }
}

/// Pops the call's arguments, first parameter first.
pub(super) fn pop_args(emu: &mut Emulator, count: usize) -> Vec<Value> {
    let mut args: Vec<Value> = (0..count).map(|_| emu.pop()).collect();
    args.reverse();
    args
}

/// A non-negative `int` argument as an index.
pub(super) fn index(value: &Value) -> Option<usize> {
    usize::try_from(value.as_i32()?).ok()
}

/// A `char` argument's code unit.
pub(super) fn code_unit(value: &Value) -> Option<u16> {
    u16::try_from(value.as_i32()?).ok()
}

pub(super) fn apply(op: Op, emu: &mut Emulator, insn: &Instruction) -> Option<()> {
    let params = callee_sig(insn)?.params;
    let result = match op {
        Op::Search(search) => return search::apply(search, emu, insn),
        Op::Format => {
            let text = pop_format_call(emu, insn)?;
            emu.push(Value::Str(text));
            return Some(());
        }
        Op::Trim(side) => edit::trim(side, emu, &params)?,
        Op::Pad(side) => edit::pad(side, emu, &params)?,
        Op::Remove => edit::remove(emu, &params)?,
        Op::Insert => edit::insert(emu, &params)?,
        Op::Replace => edit::replace(emu, &params)?,
        Op::Split => edit::split(emu, &params)?,
        Op::Join => edit::join(emu, &params)?,
        Op::Equals | Op::NotEquals => equals(op, emu, insn)?,
        Op::Concat => {
            let args = pop_args(emu, params.len());
            let mut text = String::new();
            for (param, arg) in params.iter().zip(&args) {
                match param {
                    TypeSig::SzArray(elem) => {
                        let Value::Array(items) = arg else {
                            return None;
                        };
                        for item in items.borrow().iter() {
                            text.push_str(&render(item, elem)?);
                        }
                    }
                    p if *p == TypeSig::STRING || *p == TypeSig::OBJECT => {
                        text.push_str(&render(arg, p)?)
                    }
                    _ => return None,
                }
            }
            Value::Str(text)
        }
        Op::IsNullOrEmpty => match emu.pop() {
            Value::Str(s) => Value::I32(s.is_empty() as i32),
            Value::Null => Value::I32(1),
            _ => return None,
        },
        Op::IsNullOrWhiteSpace => match emu.pop() {
            Value::Str(s) => Value::I32(s.chars().all(char::is_whitespace) as i32),
            Value::Null => Value::I32(1),
            _ => return None,
        },
        Op::CompareOrdinal => {
            if params != [TypeSig::STRING, TypeSig::STRING] {
                return None;
            }
            let [a, b] = <[Value; 2]>::try_from(pop_args(emu, 2)).ok()?;
            Value::I32(compare_ordinal(&a, &b)?)
        }
        Op::Length => Value::I32(units(&pop_str(emu)?).len() as i32),
        Op::Chars => {
            let at = index(&emu.pop())?;
            Value::I32((*units(&pop_str(emu)?).get(at)?).into())
        }
        Op::Substring => {
            let len = if params.len() == 2 {
                Some(index(&emu.pop())?)
            } else {
                None
            };
            let start = index(&emu.pop())?;
            let text = units(&pop_str(emu)?);
            let end = match len {
                Some(len) => start.checked_add(len)?,
                None => text.len(),
            };
            Value::Str(string_of(text.get(start..end)?)?)
        }
        Op::ToUpper | Op::ToLower => {
            // The culture and invariant mappings agree on ASCII only.
            if !params.is_empty() {
                return None;
            }
            let text = pop_str(emu)?;
            if !text.is_ascii() {
                return None;
            }
            Value::Str(if op == Op::ToUpper {
                text.to_ascii_uppercase()
            } else {
                text.to_ascii_lowercase()
            })
        }
        // `string.Intern(s)` returns the same string: leave it on the stack.
        Op::Intern => return Some(()),
        Op::ToCharArray => {
            let range = if member_param_count(insn) >= 2 {
                let len = index(&emu.pop())?;
                let start = index(&emu.pop())?;
                Some((start, len))
            } else {
                None
            };
            let text = units(&pop_str(emu)?);
            let slice = match range {
                Some((start, len)) => text.get(start..start.checked_add(len)?)?,
                None => &text,
            };
            let chars = slice.iter().map(|&u| Value::I32(u.into())).collect();
            Value::array(Some(TypeSig::CHAR), chars)
        }
    };
    emu.push(result);
    Some(())
}

/// `string.Equals` (instance or static, with an optional `StringComparison`),
/// `op_Equality` and `op_Inequality`. A null instance receiver throws.
fn equals(op: Op, emu: &mut Emulator, insn: &Instruction) -> Option<Value> {
    let sig = callee_sig(insn)?;
    let mut params = sig.params.as_slice();
    let cmp = match params {
        [rest @ .., TypeSig::ValueType(_)] => {
            params = rest;
            Some(search::comparison(&emu.pop())?)
        }
        _ => None,
    };
    let arity = if sig.has_this() { 1 } else { 2 };
    if params.len() != arity {
        return None;
    }
    let b = emu.pop();
    let a = emu.pop();
    let equal = match (&a, &b) {
        (Value::Null, _) if sig.has_this() => return None,
        (Value::Null, Value::Null) => true,
        (Value::Null, Value::Str(_)) | (Value::Str(_), Value::Null) => false,
        (Value::Str(x), Value::Str(y)) => search::equal(x, y, cmp.unwrap_or(Cmp::Ordinal))?,
        _ => return None,
    };
    Some(Value::I32((equal != (op == Op::NotEquals)) as i32))
}

/// `String.CompareOrdinal`: the difference of the first differing code units,
/// else of the lengths; a null orders first.
fn compare_ordinal(a: &Value, b: &Value) -> Option<i32> {
    Some(match (a, b) {
        (Value::Null, Value::Null) => 0,
        (Value::Null, Value::Str(_)) => -1,
        (Value::Str(_), Value::Null) => 1,
        (Value::Str(a), Value::Str(b)) => {
            let (a, b) = (units(a), units(b));
            a.iter()
                .zip(&b)
                .find(|(x, y)| x != y)
                .map_or(a.len() as i32 - b.len() as i32, |(x, y)| {
                    i32::from(*x) - i32::from(*y)
                })
        }
        _ => return None,
    })
}

/// Whether `insn` constructs a `String` from a `char[]` (`new String(char[])` or
/// `new String(char[], int, int)`). The overloads collapse by name, so both are
/// matched and the argument count decides.
pub(crate) fn is_string_ctor(insn: &Instruction) -> bool {
    use StringMethod as S;
    matches!(
        &insn.operand,
        Operand::Token(t) if matches!(
            t.well_known_method(),
            Some(WellKnownMethod::String(S::NewChars | S::NewCharsRange))
        )
    )
}

/// Handles `newobj String(char[])` / `(char[], int, int)`: builds the string from
/// the array's UTF-16 code units (slicing for the range form). Pushes the string.
pub(crate) fn newobj_string(insn: &Instruction, emu: &mut Emulator) -> Option<()> {
    let (start, len) = if member_param_count(insn) >= 3 {
        let len = emu.pop().as_i32()?;
        let start = emu.pop().as_i32()?;
        (Some(start), Some(len))
    } else {
        (None, None)
    };
    let array = match emu.pop() {
        Value::Array(a) => a,
        _ => return None,
    };
    // An unknown element or a lone surrogate leaves the text unknown.
    let units: Vec<u16> = array
        .borrow()
        .iter()
        .map(code_unit)
        .collect::<Option<_>>()?;
    let slice = match (start, len) {
        (Some(s), Some(l)) => {
            let s = usize::try_from(s).ok()?;
            units.get(s..s + usize::try_from(l).ok()?)?
        }
        _ => &units,
    };
    emu.push(Value::Str(string_of(slice)?));
    Some(())
}
