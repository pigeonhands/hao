//! `String`, including its `char[]` constructors.
//!
//! Indices and lengths count UTF-16 code units, as .NET's do. A result that
//! would split a surrogate pair bails, since a Rust `String` can't hold half of
//! one. Overloads share a catalog variant, so each call's own parameter types
//! pick its shape; a shape not handled (a span, a culture argument) bails.

use hao::dotnet::il::MemberToken;
use hao::dotnet::signature::TypeSig;
use hao::prelude::well_known::StringMethod;

use crate::emul::Emulator;
use crate::intrinsics::Intrinsic;
use crate::value::{Value, VmString};

use super::super::member_param_count;
use super::super::render::render;

mod edit;
mod format;
mod search;

use edit::Side;
pub(crate) use format::pop_format_call;
use search::{Cmp, Search};

/// The search a `String` search method (`IndexOf`, `StartsWith`, …) runs.
fn search_of(m: StringMethod) -> Option<Search> {
    use StringMethod as S;
    Some(match m {
        S::IndexOfStr
        | S::IndexOfChar
        | S::IndexOfCharFrom
        | S::IndexOfStrFrom
        | S::IndexOfStrComparison
        | S::IndexOfCharRange
        | S::IndexOfStrRange
        | S::IndexOfStrFromComparison
        | S::IndexOfStrRangeComparison
        | S::IndexOfCharComparison => Search::IndexOf,
        S::LastIndexOfStr
        | S::LastIndexOfChar
        | S::LastIndexOfCharFrom
        | S::LastIndexOfStrComparison => Search::LastIndexOf,
        S::StartsWith | S::StartsWithChar | S::StartsWithComparison => Search::StartsWith,
        S::EndsWith | S::EndsWithChar | S::EndsWithComparison => Search::EndsWith,
        S::ContainsStr | S::ContainsChar | S::ContainsComparison | S::ContainsCharComparison => {
            Search::Contains
        }
        _ => return None,
    })
}

/// The side a `Trim*` or `Pad*` method works on.
fn side_of(m: StringMethod) -> Side {
    use StringMethod as S;
    match m {
        S::TrimStart | S::TrimStartChar | S::TrimStartChars | S::PadLeft | S::PadLeftChar => {
            Side::Start
        }
        S::TrimEnd | S::TrimEndChar | S::TrimEndChars | S::PadRight | S::PadRightChar => Side::End,
        _ => Side::Both,
    }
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
pub(crate) fn pop_str(emu: &mut Emulator) -> Option<VmString> {
    match emu.pop() {
        Value::Str(s) => Some(s),
        _ => None,
    }
}

/// A non-negative `int` argument as an index.
pub(super) fn index(value: &Value) -> Option<usize> {
    usize::try_from(value.as_i32()?).ok()
}

/// A `char` argument's code unit.
pub(super) fn code_unit(value: &Value) -> Option<u16> {
    u16::try_from(value.as_i32()?).ok()
}

pub(super) fn call(m: StringMethod, emu: &mut Emulator, callee: &MemberToken) -> Option<Intrinsic> {
    use StringMethod as S;
    if let Some(search) = search_of(m) {
        search::apply(search, emu, callee)?;
        return Some(Intrinsic::Applied);
    }
    let params = callee.method_sig()?.params;
    let result = match m {
        S::FormatObj
        | S::FormatObj2
        | S::FormatObj3
        | S::FormatObjects
        | S::FormatProviderObjects
        | S::FormatProviderObj
        | S::FormatProviderObj2
        | S::FormatProviderObj3 => Value::Str(pop_format_call(emu, callee)?.into()),
        S::Trim
        | S::TrimChar
        | S::TrimChars
        | S::TrimStart
        | S::TrimStartChar
        | S::TrimStartChars
        | S::TrimEnd
        | S::TrimEndChar
        | S::TrimEndChars => edit::trim(side_of(m), emu, &params)?,
        S::PadLeft | S::PadLeftChar | S::PadRight | S::PadRightChar => {
            edit::pad(side_of(m), emu, &params)?
        }
        S::RemoveFrom | S::RemoveRange => edit::remove(emu, &params)?,
        S::Insert => edit::insert(emu, &params)?,
        S::ReplaceStr | S::ReplaceChar => edit::replace(emu, &params)?,
        S::SplitChars | S::SplitChar | S::SplitCharsOptions | S::SplitString | S::SplitStrings => {
            edit::split(emu, &params)?
        }
        S::JoinStrings | S::JoinObjects | S::JoinCharStrings | S::JoinCharObjects => {
            edit::join(emu, &params)?
        }
        S::EqualsStr
        | S::EqualsStatic
        | S::EqualsComparison
        | S::EqualsStaticComparison
        | S::OpEquality => equals(false, emu, callee)?,
        S::OpInequality => equals(true, emu, callee)?,
        S::Concat2
        | S::Concat3
        | S::Concat4
        | S::ConcatObj
        | S::ConcatObj2
        | S::ConcatObj3
        | S::ConcatStrings
        | S::ConcatObjects => {
            let args = emu.pop_many(params.len());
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
            Value::Str(text.into())
        }
        S::IsNullOrEmpty => match emu.pop() {
            Value::Str(s) => Value::I32(s.is_empty() as i32),
            Value::Null => Value::I32(1),
            _ => return None,
        },
        S::IsNullOrWhiteSpace => match emu.pop() {
            Value::Str(s) => Value::I32(s.chars().all(char::is_whitespace) as i32),
            Value::Null => Value::I32(1),
            _ => return None,
        },
        S::CompareOrdinal => {
            if params != [TypeSig::STRING, TypeSig::STRING] {
                return None;
            }
            let [a, b] = <[Value; 2]>::try_from(emu.pop_many(2)).ok()?;
            Value::I32(compare_ordinal(&a, &b)?)
        }
        S::GetLength => Value::I32(units(&pop_str(emu)?).len() as i32),
        S::GetChars => {
            let at = index(&emu.pop())?;
            Value::I32((*units(&pop_str(emu)?).get(at)?).into())
        }
        S::SubstringI32 | S::SubstringLen => {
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
            Value::Str(string_of(text.get(start..end)?)?.into())
        }
        S::ToUpper | S::ToUpperInv | S::ToLower | S::ToLowerInv => {
            // The culture and invariant mappings agree on ASCII only.
            if !params.is_empty() {
                return None;
            }
            let text = pop_str(emu)?;
            if !text.is_ascii() {
                return None;
            }
            Value::Str(if matches!(m, S::ToUpper | S::ToUpperInv) {
                text.to_ascii_uppercase().into()
            } else {
                text.to_ascii_lowercase().into()
            })
        }
        // `string.Intern(s)` returns the same string: leave it on the stack.
        S::Intern => return Some(Intrinsic::Applied),
        S::ToCharArray | S::ToCharArrayRange => {
            let range = if member_param_count(callee) >= 2 {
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
        // The char[] constructors run through `newobj`.
        _ => return Some(Intrinsic::Unhandled),
    };
    Some(Intrinsic::Value(result))
}

/// `string.Equals` (instance or static, with an optional `StringComparison`),
/// `op_Equality` and `op_Inequality`. A null instance receiver throws.
/// `String.Equals` and `==`, or `!=` when `negate`.
fn equals(negate: bool, emu: &mut Emulator, callee: &MemberToken) -> Option<Value> {
    let sig = callee.method_sig()?;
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
    Some(Value::I32((equal != negate) as i32))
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

/// Handles `newobj String(char[])` / `(char[], int, int)`: builds the string from
/// the array's UTF-16 code units (slicing for the range form). Pushes the string.
pub(crate) fn newobj_string(callee: &MemberToken, emu: &mut Emulator) -> Option<()> {
    let (start, len) = if member_param_count(callee) >= 3 {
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
    emu.push(Value::Str(string_of(slice)?.into()));
    Some(())
}
