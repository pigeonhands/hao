//! `System.Char` classification, case mapping, `ToString`, `GetNumericValue`
//! and the UTF-32 conversions.
//!
//! A `char` is a UTF-16 code unit on the stack. Classification and case mapping
//! are exact for ASCII. Beyond ASCII they bail: .NET classifies by Unicode
//! general category (`IsDigit` is `Nd` only), which Rust's `char` predicates
//! don't match. The exceptions are white space, as both use the same set, and
//! the control and surrogate tests, which are fixed code-unit ranges.

use hao::dotnet::il::MemberToken;
use hao::prelude::well_known::CharMethod;

use crate::emul::Emulator;
use crate::intrinsics::Intrinsic;
use crate::value::{FloatWidth, Value};

use super::super::{member_param_count, pop_deref};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Class {
    Digit,
    Letter,
    LetterOrDigit,
    WhiteSpace,
    Upper,
    Lower,
    Control,
    Number,
    Punctuation,
    Symbol,
    Separator,
    HighSurrogate,
    LowSurrogate,
}

/// The class a `Char.Is*` method tests for.
fn class_of(m: CharMethod) -> Option<Class> {
    use CharMethod as C;
    Some(match m {
        C::IsDigit | C::IsDigitAt => Class::Digit,
        C::IsLetter | C::IsLetterAt => Class::Letter,
        C::IsLetterOrDigit | C::IsLetterOrDigitAt => Class::LetterOrDigit,
        C::IsWhiteSpace | C::IsWhiteSpaceAt => Class::WhiteSpace,
        C::IsUpper | C::IsUpperAt => Class::Upper,
        C::IsLower | C::IsLowerAt => Class::Lower,
        C::IsControl | C::IsControlAt => Class::Control,
        C::IsNumber | C::IsNumberAt => Class::Number,
        C::IsPunctuation | C::IsPunctuationAt => Class::Punctuation,
        C::IsSymbol | C::IsSymbolAt => Class::Symbol,
        C::IsSeparator | C::IsSeparatorAt => Class::Separator,
        C::IsHighSurrogate => Class::HighSurrogate,
        C::IsLowSurrogate => Class::LowSurrogate,
        // Not a classification: handled in `call`.
        C::ToUpper
        | C::ToLower
        | C::ToUpperInvariant
        | C::ToLowerInvariant
        | C::ToString
        | C::ToStringStatic
        | C::GetNumericValue
        | C::ConvertToUtf32
        | C::ConvertFromUtf32 => return None,
    })
}

pub(super) fn call(m: CharMethod, emu: &mut Emulator, callee: &MemberToken) -> Option<Intrinsic> {
    use CharMethod as C;
    match m {
        C::ToUpper | C::ToUpperInvariant | C::ToLower | C::ToLowerInvariant => {
            let unit = code_unit(emu.pop())?;
            let ascii = u8::try_from(unit).ok().filter(u8::is_ascii)?;
            let mapped = if matches!(m, C::ToUpper | C::ToUpperInvariant) {
                ascii.to_ascii_uppercase()
            } else {
                ascii.to_ascii_lowercase()
            };
            emu.push(Value::I32(mapped.into()));
        }
        C::ToString | C::ToStringStatic => {
            // Instance `ToString()` receives the char's address; the static
            // `ToString(char)` the char itself.
            let unit = code_unit(pop_deref(emu))?;
            // A lone surrogate has no `String` form.
            emu.push(Value::Str(String::from_utf16(&[unit]).ok()?.into()));
        }
        // An ASCII digit is its value and any other ASCII character -1; past
        // ASCII (fractions, other numeral systems) isn't modeled.
        C::GetNumericValue => {
            let unit = code_unit(emu.pop())?;
            let ascii = u8::try_from(unit).ok().filter(u8::is_ascii)?;
            let value = if ascii.is_ascii_digit() {
                f64::from(ascii - b'0')
            } else {
                -1.0
            };
            emu.push(Value::F64(value, FloatWidth::R8));
        }
        // `ConvertToUtf32(high, low)` joins a surrogate pair; anything else
        // throws ArgumentOutOfRangeException.
        C::ConvertToUtf32 => {
            let low = code_unit(emu.pop())?;
            let high = code_unit(emu.pop())?;
            if !(0xD800..=0xDBFF).contains(&high) || !(0xDC00..=0xDFFF).contains(&low) {
                return None;
            }
            let code_point =
                0x10000 + ((u32::from(high) - 0xD800) << 10) + (u32::from(low) - 0xDC00);
            emu.push(Value::I32(code_point as i32));
        }
        // A scalar value as its one or two UTF-16 units; a surrogate or a code
        // point past U+10FFFF throws.
        C::ConvertFromUtf32 => {
            let code_point = u32::try_from(emu.pop().as_i32()?).ok()?;
            emu.push(Value::Str(char::from_u32(code_point)?.to_string().into()));
        }
        C::IsDigit
        | C::IsDigitAt
        | C::IsLetter
        | C::IsLetterAt
        | C::IsLetterOrDigit
        | C::IsLetterOrDigitAt
        | C::IsWhiteSpace
        | C::IsWhiteSpaceAt
        | C::IsUpper
        | C::IsUpperAt
        | C::IsLower
        | C::IsLowerAt
        | C::IsControl
        | C::IsControlAt
        | C::IsNumber
        | C::IsNumberAt
        | C::IsPunctuation
        | C::IsPunctuationAt
        | C::IsSymbol
        | C::IsSymbolAt
        | C::IsSeparator
        | C::IsSeparatorAt
        | C::IsHighSurrogate
        | C::IsLowSurrogate => {
            let Some(class) = class_of(m) else {
                return Some(Intrinsic::Unhandled);
            };
            // `(string s, int index)` tests `s[index]`; `(char c)` tests `c`.
            let unit = if member_param_count(callee) == 2 {
                let index = usize::try_from(emu.pop().as_i32()?).ok()?;
                let text = emu.pop();
                text.as_str()?.encode_utf16().nth(index)?
            } else {
                code_unit(emu.pop())?
            };
            emu.push(Value::I32(is(class, unit)? as i32));
        }
    }
    Some(Intrinsic::Applied)
}

fn code_unit(value: Value) -> Option<u16> {
    u16::try_from(value.as_i32()?).ok()
}

/// `None` where the answer depends on Unicode data this doesn't model.
fn is(class: Class, unit: u16) -> Option<bool> {
    let ascii = || u8::try_from(unit).ok().filter(u8::is_ascii);
    Some(match class {
        // A surrogate is never white space.
        Class::WhiteSpace => char::from_u32(unit.into()).is_some_and(char::is_whitespace),
        Class::Digit => ascii()?.is_ascii_digit(),
        Class::Letter => ascii()?.is_ascii_alphabetic(),
        Class::LetterOrDigit => ascii()?.is_ascii_alphanumeric(),
        Class::Upper => ascii()?.is_ascii_uppercase(),
        Class::Lower => ascii()?.is_ascii_lowercase(),
        Class::HighSurrogate => (0xD800..=0xDBFF).contains(&unit),
        Class::LowSurrogate => (0xDC00..=0xDFFF).contains(&unit),
        // The C0 and C1 control ranges.
        Class::Control => unit <= 0x1F || (0x7F..=0x9F).contains(&unit),
        // The ASCII members of the Unicode categories .NET tests.
        Class::Number => ascii()?.is_ascii_digit(),
        Class::Punctuation => matches!(
            ascii()?,
            b'!' | b'"'
                | b'#'
                | b'%'
                | b'&'
                | b'\''
                | b'('
                | b')'
                | b'*'
                | b','
                | b'-'
                | b'.'
                | b'/'
                | b':'
                | b';'
                | b'?'
                | b'@'
                | b'['
                | b'\\'
                | b']'
                | b'_'
                | b'{'
                | b'}'
        ),
        Class::Symbol => matches!(
            ascii()?,
            b'$' | b'+' | b'<' | b'=' | b'>' | b'^' | b'`' | b'|' | b'~'
        ),
        // Tab and the line breaks are control characters, not separators.
        Class::Separator => ascii()? == b' ',
    })
}
