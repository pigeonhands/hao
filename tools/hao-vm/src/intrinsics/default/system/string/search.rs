//! `IndexOf`, `LastIndexOf`, `StartsWith`, `EndsWith`, `Contains` and
//! comparison-aware equality.
//!
//! An ordinal comparison is exact. A linguistic (culture) one is matched only
//! where it provably agrees with ordinal: both strings drawn from printable
//! ASCII except `-` and `'`. Outside that, ICU ignores control characters and
//! treats `"\r\n"` as one unit, and .NET Framework weights `-` and `'` specially,
//! so the run bails rather than guess.

use hao::dotnet::il::MemberToken;
use hao::dotnet::signature::TypeSig;

use crate::emul::Emulator;
use crate::value::{Value, VmString};

use super::{code_unit, index, pop_str};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Search {
    IndexOf,
    LastIndexOf,
    StartsWith,
    EndsWith,
    Contains,
}

/// A `StringComparison`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Cmp {
    Culture,
    CultureIgnoreCase,
    Ordinal,
    OrdinalIgnoreCase,
}

pub(super) fn comparison(value: &Value) -> Option<Cmp> {
    Some(match value.as_i32()? {
        0 | 2 => Cmp::Culture,
        1 | 3 => Cmp::CultureIgnoreCase,
        4 => Cmp::Ordinal,
        5 => Cmp::OrdinalIgnoreCase,
        _ => return None,
    })
}

/// Whether `texts` compare under `cmp` as code units, ASCII-case-folded when
/// the result is `Some(true)`. `None` when the comparison needs Unicode or
/// culture data this doesn't model.
fn ignore_case(cmp: Cmp, texts: &[&[u16]]) -> Option<bool> {
    let all = |ok: fn(u16) -> bool| texts.iter().all(|t| t.iter().all(|&u| ok(u)));
    match cmp {
        Cmp::Ordinal => Some(false),
        Cmp::OrdinalIgnoreCase => all(|u| u < 0x80).then_some(true),
        Cmp::Culture | Cmp::CultureIgnoreCase => {
            all(culture_neutral).then_some(cmp == Cmp::CultureIgnoreCase)
        }
    }
}

/// A code unit a linguistic comparison matches exactly as ordinal does.
fn culture_neutral(unit: u16) -> bool {
    (0x20..0x7F).contains(&unit) && unit != u16::from(b'-') && unit != u16::from(b'\'')
}

fn fold(unit: u16, ignore_case: bool) -> u16 {
    if ignore_case && (u16::from(b'a')..=u16::from(b'z')).contains(&unit) {
        unit - 0x20
    } else {
        unit
    }
}

fn same(a: &[u16], b: &[u16], ignore_case: bool) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|(x, y)| fold(*x, ignore_case) == fold(*y, ignore_case))
}

/// The first index at or after `from` where `needle` occurs in `hay`.
fn find(hay: &[u16], needle: &[u16], from: usize, ignore_case: bool) -> Option<usize> {
    (from..=hay.len().checked_sub(needle.len())?)
        .find(|&i| same(&hay[i..i + needle.len()], needle, ignore_case))
}

fn rfind(hay: &[u16], needle: &[u16], ignore_case: bool) -> Option<usize> {
    (0..=hay.len().checked_sub(needle.len())?)
        .rev()
        .find(|&i| same(&hay[i..i + needle.len()], needle, ignore_case))
}

pub(super) fn equal(a: &[u16], b: &[u16], cmp: Cmp) -> Option<bool> {
    let ignore_case = ignore_case(cmp, &[a, b])?;
    Some(same(a, b, ignore_case))
}

pub(super) fn apply(search: Search, emu: &mut Emulator, callee: &MemberToken) -> Option<()> {
    callee.with_method_sig(|sig| {
        let mut params = sig.params.as_slice();
        let explicit = match params {
            [rest @ .., TypeSig::ValueType(_)] => {
                params = rest;
                Some(comparison(&emu.pop())?)
            }
            _ => None,
        };
        // The needle, then up to two `int`s: a start index and a count.
        let (needle_type, ints) = params.split_first()?;
        if ints.len() > 2 || ints.iter().any(|p| *p != TypeSig::INT32) {
            return None;
        }
        let mut bounds = Vec::new();
        for _ in ints {
            bounds.push(index(&emu.pop())?);
        }
        bounds.reverse();
        let is_char = *needle_type == TypeSig::CHAR;
        let needle = match emu.pop() {
            v if is_char => VmString::from_units([code_unit(&v)?]),
            Value::Str(s) if *needle_type == TypeSig::STRING => s,
            // A null needle throws ArgumentNullException.
            _ => return None,
        };
        let hay = pop_str(emu)?;
        let (hay, needle) = (hay.units(), needle.units());
        // The char overloads and `Contains` are ordinal; the rest default to the
        // current culture.
        let cmp = explicit.unwrap_or(if is_char || search == Search::Contains {
            Cmp::Ordinal
        } else {
            Cmp::Culture
        });
        let ignore_case = ignore_case(cmp, &[hay, needle])?;
        let result = match search {
            Search::IndexOf => {
                let start = bounds.first().copied().unwrap_or(0);
                let end = match bounds.get(1) {
                    Some(count) => start.checked_add(*count)?,
                    None => hay.len(),
                };
                let window = hay.get(..end).filter(|_| start <= end)?;
                find(window, needle, start, ignore_case).map_or(-1, |i| i as i32)
            }
            Search::LastIndexOf => {
                // An empty needle's answer changed between .NET versions.
                if needle.is_empty() || bounds.len() > 1 {
                    return None;
                }
                let end = match bounds.first() {
                    None => hay.len(),
                    // `LastIndexOf(char, start)` searches back from `start`.
                    Some(&start) if is_char && start < hay.len() => start + 1,
                    Some(_) => return None,
                };
                rfind(&hay[..end], needle, ignore_case).map_or(-1, |i| i as i32)
            }
            Search::StartsWith | Search::EndsWith | Search::Contains if !bounds.is_empty() => {
                return None
            }
            Search::StartsWith => {
                let found =
                    hay.len() >= needle.len() && same(&hay[..needle.len()], needle, ignore_case);
                found as i32
            }
            Search::EndsWith => {
                let found = hay.len() >= needle.len()
                    && same(&hay[hay.len() - needle.len()..], needle, ignore_case);
                found as i32
            }
            Search::Contains => find(hay, needle, 0, ignore_case).is_some() as i32,
        };
        emu.push(Value::I32(result));
        Some(())
    })?
}

#[cfg(test)]
mod tests {
    use super::*;

    fn equal_text(a: &str, b: &str, cmp: Cmp) -> Option<bool> {
        let (a, b): (Vec<u16>, Vec<u16>) = (a.encode_utf16().collect(), b.encode_utf16().collect());
        equal(&a, &b, cmp)
    }

    #[test]
    fn culture_comparison_matches_ordinal_only_on_neutral_text() {
        assert_eq!(
            equal_text("Hello, World", "Hello, World", Cmp::Culture),
            Some(true)
        );
        assert_eq!(equal_text("abc", "ABC", Cmp::CultureIgnoreCase), Some(true));
        assert_eq!(equal_text("co-op", "coop", Cmp::Culture), None);
        assert_eq!(equal_text("a\r\nb", "a\nb", Cmp::Culture), None);
        assert_eq!(equal_text("a\r\nb", "a\nb", Cmp::Ordinal), Some(false));
        assert_eq!(equal_text("Ä", "ä", Cmp::OrdinalIgnoreCase), None);
    }
}
