//! `Comparer<T>.Default`, as sorting and `OrderBy` compare keys: numbers by
//! value, strings as the current culture orders them, `null` first.

use std::cmp::Ordering;

use hao::dotnet::signature::{PrimitiveType, TypeSig};

use crate::value::Value;

/// `Comparer<T>.Default.Compare(a, b)` for values of type `ty`. `None` when
/// that isn't known here: an unknown value, an integer whose type (signed or
/// not) isn't given, a type with its own `CompareTo`, or text whose culture
/// order isn't modeled (see [`culture_order`]).
pub(super) fn compare(a: &Value, b: &Value, ty: Option<&TypeSig>) -> Option<Ordering> {
    use PrimitiveType as P;
    let primitive = match ty {
        Some(TypeSig::Primitive(p)) => Some(*p),
        _ => None,
    };
    Some(match (a, b) {
        (Value::Null, Value::Null) => Ordering::Equal,
        (Value::Null, Value::Str(_)) => Ordering::Less,
        (Value::Str(_), Value::Null) => Ordering::Greater,
        (Value::Str(x), Value::Str(y)) => culture_order(&x.to_string()?, &y.to_string()?)?,
        (Value::I32(x), Value::I32(y)) => match primitive? {
            P::U4 => (*x as u32).cmp(&(*y as u32)),
            P::Boolean | P::Char | P::I1 | P::U1 | P::I2 | P::U2 | P::I4 => x.cmp(y),
            // Held as another kind of value.
            P::I8 | P::U8 | P::I | P::U | P::R4 | P::R8 => return None,
            P::Void | P::String | P::Object | P::TypedByRef => return None,
        },
        (Value::I64(x), Value::I64(y)) => match primitive? {
            P::U8 | P::U => (*x as u64).cmp(&(*y as u64)),
            P::I8 | P::I => x.cmp(y),
            // Held as another kind of value.
            P::Boolean | P::Char | P::I1 | P::U1 | P::I2 | P::U2 | P::I4 | P::U4 => return None,
            P::R4 | P::R8 => return None,
            P::Void | P::String | P::Object | P::TypedByRef => return None,
        },
        // `Double.CompareTo`: NaN orders first, and equals itself.
        (Value::F64(x, _), Value::F64(y, _)) => match (x.is_nan(), y.is_nan()) {
            (true, true) => Ordering::Equal,
            (true, false) => Ordering::Less,
            (false, true) => Ordering::Greater,
            (false, false) => x.partial_cmp(y)?,
        },
        _ => return None,
    })
}

/// How the current culture orders two strings of ASCII letters and digits,
/// as .NET's default comparison does (ICU and NLS agree here): by their
/// letters and digits first (digits before letters, case ignored, a prefix
/// before what extends it), then at the first difference in case, lowercase
/// first. `None` for any other character, whose weight isn't modeled.
pub(crate) fn culture_order(a: &str, b: &str) -> Option<Ordering> {
    fn primary(c: char) -> Option<u32> {
        match c {
            '0'..='9' => Some(c as u32 - '0' as u32),
            'a'..='z' => Some(10 + c as u32 - 'a' as u32),
            'A'..='Z' => Some(10 + c as u32 - 'A' as u32),
            _ => None,
        }
    }
    let weights = |s: &str| s.chars().map(primary).collect::<Option<Vec<_>>>();
    let by_letter = weights(a)?.cmp(&weights(b)?);
    if by_letter != Ordering::Equal {
        return Some(by_letter);
    }
    let by_case = a
        .chars()
        .zip(b.chars())
        .map(|(x, y)| x.is_ascii_uppercase().cmp(&y.is_ascii_uppercase()))
        .find(|o| *o != Ordering::Equal)
        .unwrap_or(Ordering::Equal);
    Some(by_case)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn culture_order_matches_dotnet() {
        // `new[] { "b", "A", "a", "B", "10", "9", "ab", "Ab", "aB", "a1", "Z", "z" }
        // .OrderBy(w => w)` on .NET 9.
        let mut words = [
            "b", "A", "a", "B", "10", "9", "ab", "Ab", "aB", "a1", "Z", "z",
        ];
        words.sort_by(|a, b| culture_order(a, b).unwrap());
        assert_eq!(
            words,
            ["10", "9", "a", "A", "a1", "ab", "aB", "Ab", "b", "B", "z", "Z"]
        );
        assert_eq!(culture_order("", "a"), Some(Ordering::Less));
        assert_eq!(culture_order("a-b", "ab"), None);
    }

    #[test]
    fn integers_need_their_type() {
        let int = TypeSig::INT32;
        let uint = TypeSig::UINT32;
        let (minus_one, one) = (Value::I32(-1), Value::I32(1));
        assert_eq!(compare(&minus_one, &one, Some(&int)), Some(Ordering::Less));
        assert_eq!(
            compare(&minus_one, &one, Some(&uint)),
            Some(Ordering::Greater)
        );
        assert_eq!(compare(&minus_one, &one, None), None);
    }
}
