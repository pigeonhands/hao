//! Comparing two values: what the comparison opcodes (`ceq`, `cgt`, `clt`
//! and the `.un` forms) push and what the conditional branches (`beq` to
//! `blt.un`) decide on.

use crate::value::Value;

/// The relation a comparison tests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Comparison {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

/// Whether `a` stands in `comparison` to `b`; `None` when that isn't known.
///
/// Integers compare signed, or as unsigned bit patterns when `unsigned`; an
/// `int32` against a 64-bit or native integer is widened first, zero-
/// extended when `unsigned` and sign-extended otherwise. Floats compare
/// ordered, or unordered when `unsigned`: a NaN operand makes an unordered
/// `<`, `<=`, `>` or `>=` true. References compare by identity, and only for
/// equality, except against `null`: `a > null` unsigned is `a != null`.
pub(crate) fn compare(
    a: &Value,
    b: &Value,
    comparison: Comparison,
    unsigned: bool,
) -> Option<bool> {
    use Comparison as C;
    let widen = |value: i32| {
        if unsigned {
            value as u32 as i64
        } else {
            value as i64
        }
    };
    match (a, b) {
        (Value::I32(x), Value::I32(y)) => {
            Some(integers(*x as i64, *y as i64, comparison, unsigned, 32))
        }
        (Value::I64(x), Value::I64(y)) => Some(integers(*x, *y, comparison, unsigned, 64)),
        (Value::I32(x), Value::I64(y)) => Some(integers(widen(*x), *y, comparison, unsigned, 64)),
        (Value::I64(x), Value::I32(y)) => Some(integers(*x, widen(*y), comparison, unsigned, 64)),
        (Value::F64(x, _), Value::F64(y, _)) => {
            let unordered = unsigned && (x.is_nan() || y.is_nan());
            Some(match comparison {
                C::Eq => x == y,
                C::Ne => x != y,
                C::Lt => x < y || unordered,
                C::Le => x <= y || unordered,
                C::Gt => x > y || unordered,
                C::Ge => x >= y || unordered,
            })
        }
        _ => match comparison {
            C::Eq => a.same_reference(b),
            C::Ne => a.same_reference(b).map(|same| !same),
            // `cgt.un` against `null` is how C# writes `x != null`.
            C::Gt if unsigned && *b == Value::Null => match a {
                Value::Null => Some(false),
                a => a.is_reference().then_some(true),
            },
            C::Lt | C::Le | C::Gt | C::Ge => None,
        },
    }
}

/// Two integers of `bits` width (held sign-extended in an `i64`) compared
/// signed, or as unsigned bit patterns.
fn integers(a: i64, b: i64, comparison: Comparison, unsigned: bool, bits: u32) -> bool {
    use Comparison as C;
    if unsigned {
        let (a, b) = if bits == 32 {
            (a as u32 as u64, b as u32 as u64)
        } else {
            (a as u64, b as u64)
        };
        match comparison {
            C::Eq => a == b,
            C::Ne => a != b,
            C::Lt => a < b,
            C::Le => a <= b,
            C::Gt => a > b,
            C::Ge => a >= b,
        }
    } else {
        match comparison {
            C::Eq => a == b,
            C::Ne => a != b,
            C::Lt => a < b,
            C::Le => a <= b,
            C::Gt => a > b,
            C::Ge => a >= b,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integers_compare_by_sign_or_by_bits() {
        let (minus_one, one) = (Value::I32(-1), Value::I32(1));
        assert_eq!(compare(&minus_one, &one, Comparison::Lt, false), Some(true));
        assert_eq!(compare(&minus_one, &one, Comparison::Lt, true), Some(false));
        // An int32 against an int64 widens by the comparison's signedness.
        let wide = Value::I64(-1);
        assert_eq!(
            compare(&minus_one, &wide, Comparison::Eq, false),
            Some(true)
        );
        assert_eq!(compare(&minus_one, &wide, Comparison::Ne, true), Some(true));
    }

    #[test]
    fn nan_is_unordered() {
        use crate::value::FloatWidth::R8;
        let (nan, one) = (Value::F64(f64::NAN, R8), Value::F64(1.0, R8));
        assert_eq!(compare(&nan, &one, Comparison::Gt, false), Some(false));
        assert_eq!(compare(&nan, &one, Comparison::Gt, true), Some(true));
        assert_eq!(compare(&nan, &nan, Comparison::Eq, false), Some(false));
    }

    #[test]
    fn references_compare_by_identity_and_against_null() {
        let text = Value::Str("a".into());
        assert_eq!(
            compare(&Value::Null, &Value::Null, Comparison::Eq, false),
            Some(true)
        );
        assert_eq!(
            compare(&text, &Value::Null, Comparison::Ne, true),
            Some(true)
        );
        assert_eq!(
            compare(&text, &Value::Null, Comparison::Gt, true),
            Some(true)
        );
        assert_eq!(
            compare(&Value::Null, &Value::Null, Comparison::Gt, true),
            Some(false)
        );
        assert_eq!(compare(&text, &Value::Null, Comparison::Lt, false), None);
    }
}
