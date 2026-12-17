//! `System.Char` classification, case mapping and `ToString`.
//!
//! A `char` is a UTF-16 code unit on the stack. Classification and case mapping
//! are exact for ASCII. Beyond ASCII they bail: .NET classifies by Unicode
//! general category (`IsDigit` is `Nd` only), which Rust's `char` predicates
//! don't match. White space is the exception, as both use the same set.

use hao::dotnet::il::MemberToken;
use hao::prelude::well_known::CharMethod;

use crate::emul::Emulator;
use crate::value::Value;

use super::super::{member_param_count, pop_deref};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Class {
    Digit,
    Letter,
    LetterOrDigit,
    WhiteSpace,
    Upper,
    Lower,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Op {
    Is(Class),
    ToUpper,
    ToLower,
    ToString,
}

pub(super) fn recognize(m: CharMethod) -> Op {
    use CharMethod as C;
    match m {
        C::IsDigit | C::IsDigitAt => Op::Is(Class::Digit),
        C::IsLetter | C::IsLetterAt => Op::Is(Class::Letter),
        C::IsLetterOrDigit | C::IsLetterOrDigitAt => Op::Is(Class::LetterOrDigit),
        C::IsWhiteSpace | C::IsWhiteSpaceAt => Op::Is(Class::WhiteSpace),
        C::IsUpper | C::IsUpperAt => Op::Is(Class::Upper),
        C::IsLower | C::IsLowerAt => Op::Is(Class::Lower),
        C::ToUpper | C::ToUpperInvariant => Op::ToUpper,
        C::ToLower | C::ToLowerInvariant => Op::ToLower,
        C::ToString | C::ToStringStatic => Op::ToString,
    }
}

pub(super) fn apply(op: Op, emu: &mut Emulator, callee: &MemberToken) -> Option<()> {
    match op {
        Op::Is(class) => {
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
        Op::ToUpper | Op::ToLower => {
            let unit = code_unit(emu.pop())?;
            let ascii = u8::try_from(unit).ok().filter(u8::is_ascii)?;
            let mapped = if op == Op::ToUpper {
                ascii.to_ascii_uppercase()
            } else {
                ascii.to_ascii_lowercase()
            };
            emu.push(Value::I32(mapped.into()));
        }
        Op::ToString => {
            // Instance `ToString()` receives the char's address; the static
            // `ToString(char)` the char itself.
            let unit = code_unit(pop_deref(emu))?;
            // A lone surrogate has no `String` form.
            emu.push(Value::Str(String::from_utf16(&[unit]).ok()?));
        }
    }
    Some(())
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
    })
}
