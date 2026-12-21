//! `ToString`, `Parse`/`TryParse` and the `IsNaN`/`IsInfinity`/… predicates on
//! `Double` and `Single`.
//!
//! Formatting and parsing follow the invariant culture, and a result is given
//! only where it is the text or number .NET gives: anything else bails rather
//! than risk a divergent answer. `ToString` models the shortest round-trip form
//! (`""`, `G`, `R`) where .NET writes it without an exponent, and fixed point
//! (`F[n]`), which both write from the value's exact decimal expansion. Parsing
//! models the `NumberStyles` flags for white space, a leading sign, a decimal
//! point and an exponent, plus .NET's `Infinity`/`NaN` spellings; `Single`
//! parses straight to `f32`, so it rounds once, as .NET does.

use hao::dotnet::il::MemberToken;

use crate::emul::Emulator;
use crate::value::{FloatWidth, Value};

use super::super::{pop_deref, write_ref};
use super::integer::{is_number_white, params, NumberStyles, Param};

/// Which member of a float type a call targets.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Member {
    ToString,
    Parse,
    TryParse,
    IsNaN,
    IsInfinity,
    IsPositiveInfinity,
    IsNegativeInfinity,
    IsFinite,
    IsNegative,
}

/// Maps a `DoubleMethod`/`SingleMethod` value (they share variant names) to
/// its [`Member`].
macro_rules! member_of {
    ($methods:ident, $m:expr) => {{
        use $crate::intrinsics::default::system::float::Member;
        match $m {
            $methods::ToString
            | $methods::ToStringFormat
            | $methods::ToStringProvider
            | $methods::ToStringFormatProvider => Member::ToString,
            $methods::Parse
            | $methods::ParseStyles
            | $methods::ParseProvider
            | $methods::ParseStylesProvider => Member::Parse,
            $methods::TryParse | $methods::TryParseStyles => Member::TryParse,
            $methods::IsNaN => Member::IsNaN,
            $methods::IsInfinity => Member::IsInfinity,
            $methods::IsPositiveInfinity => Member::IsPositiveInfinity,
            $methods::IsNegativeInfinity => Member::IsNegativeInfinity,
            $methods::IsFinite => Member::IsFinite,
            $methods::IsNegative => Member::IsNegative,
        }
    }};
}
pub(super) use member_of;

/// `member` of the float type of `width`.
pub(super) fn call(
    width: FloatWidth,
    member: Member,
    emu: &mut Emulator,
    callee: &MemberToken,
) -> Option<()> {
    match member {
        Member::ToString => to_string(width, emu, callee),
        Member::Parse => parse(width, emu, callee, false),
        Member::TryParse => parse(width, emu, callee, true),
        Member::IsNaN
        | Member::IsInfinity
        | Member::IsPositiveInfinity
        | Member::IsNegativeInfinity
        | Member::IsFinite
        | Member::IsNegative => predicate(member, emu),
    }
}

/// The stack value of a float of `width`.
fn float_value(width: FloatWidth, v: f64) -> Value {
    match width {
        FloatWidth::R4 => Value::F64(v as f32 as f64, FloatWidth::R4),
        FloatWidth::R8 => Value::F64(v, FloatWidth::R8),
    }
}

fn predicate(member: Member, emu: &mut Emulator) -> Option<()> {
    let Value::F64(v, _) = emu.pop() else {
        return None;
    };
    let answer = match member {
        Member::IsNaN => v.is_nan(),
        Member::IsInfinity => v.is_infinite(),
        Member::IsPositiveInfinity => v == f64::INFINITY,
        Member::IsNegativeInfinity => v == f64::NEG_INFINITY,
        Member::IsFinite => v.is_finite(),
        // The sign bit, so `-0.0` is negative. A NaN's sign depends on how the
        // runtime produced it, which isn't modeled.
        Member::IsNegative if v.is_nan() => return None,
        Member::IsNegative => v.is_sign_negative(),
        Member::ToString | Member::Parse | Member::TryParse => return None,
    };
    emu.push(Value::I32(answer as i32));
    Some(())
}

fn to_string(width: FloatWidth, emu: &mut Emulator, callee: &MemberToken) -> Option<()> {
    let mut format = Value::Null;
    for param in params(callee)?.iter().rev() {
        let arg = emu.pop();
        match param {
            Param::Provider => {}
            Param::Str => format = arg,
            Param::Styles | Param::Out => return None,
        }
    }
    // Instance `ToString` receives the value's address.
    let Value::F64(v, _) = pop_deref(emu) else {
        return None;
    };
    let text = match format {
        Value::Null => format_float(width, v, "")?,
        Value::Str(f) => format_float(width, v, &f.to_string()?)?,
        _ => return None,
    };
    emu.push(Value::Str(text.into()));
    Some(())
}

/// The format a float `ToString` was given.
enum Format {
    /// `""`, `G`/`g` or `R`/`r` without a precision: the shortest text that
    /// reads back as the same value.
    RoundTrip,
    /// `F[n]`/`f[n]`: `n` digits after the point (2 by default).
    Fixed(usize),
}

impl Format {
    /// `None` for a format this doesn't model: a precision on `G`, `E`, `N`,
    /// `P`, `C`, a custom pattern, or an invalid one (`X`, which .NET rejects).
    fn of(format: &str) -> Option<Format> {
        let mut chars = format.chars();
        let Some(spec) = chars.next() else {
            return Some(Format::RoundTrip);
        };
        let rest = chars.as_str();
        match spec {
            'G' | 'g' | 'R' | 'r' if rest.is_empty() => Some(Format::RoundTrip),
            'F' | 'f' if rest.is_empty() => Some(Format::Fixed(2)),
            'F' | 'f' if rest.len() <= 2 && rest.bytes().all(|b| b.is_ascii_digit()) => {
                rest.parse().ok().map(Format::Fixed)
            }
            _ => None,
        }
    }
}

/// `v.ToString(format)` under the invariant culture, for a float of `width`.
/// `None` where the text could differ from .NET's.
pub(crate) fn format_float(width: FloatWidth, v: f64, format: &str) -> Option<String> {
    let format = Format::of(format)?;
    if v.is_nan() {
        return Some("NaN".into());
    }
    if v.is_infinite() {
        return Some(if v < 0.0 { "-Infinity" } else { "Infinity" }.into());
    }
    match format {
        Format::RoundTrip => round_trip(width, v),
        // Both write the exact decimal expansion, rounded half to even at the
        // last digit; a `Single` widens to `f64` exactly.
        Format::Fixed(digits) => Some(format!("{v:.digits$}")),
    }
}

/// The shortest round-trip text, where .NET writes it without an exponent:
/// a decimal exponent from -5 up to one less than the type's round-trip digit
/// count (17 for `Double`, 9 for `Single`). Rust's shortest digits are the same
/// digits, and it never writes an exponent.
fn round_trip(width: FloatWidth, v: f64) -> Option<String> {
    let (scientific, fixed, max_digits) = match width {
        FloatWidth::R4 => {
            let v = v as f32;
            (format!("{v:e}"), format!("{v}"), 9)
        }
        FloatWidth::R8 => (format!("{v:e}"), format!("{v}"), 17),
    };
    let exponent: i32 = scientific.split_once('e')?.1.parse().ok()?;
    (v == 0.0 || (-5 < exponent && exponent < max_digits)).then_some(fixed)
}

fn parse(
    width: FloatWidth,
    emu: &mut Emulator,
    callee: &MemberToken,
    try_parse: bool,
) -> Option<()> {
    let mut shape = params(callee)?;
    let out = if try_parse {
        if shape.pop()? != Param::Out {
            return None;
        }
        Some(emu.pop())
    } else {
        None
    };
    if shape.first() != Some(&Param::Str) {
        return None;
    }
    let mut styles = NumberStyles::FLOAT_AND_THOUSANDS;
    for param in shape[1..].iter().rev() {
        let arg = emu.pop();
        match param {
            Param::Provider => {}
            Param::Styles => styles = NumberStyles(arg.as_i32()? as u32),
            Param::Str | Param::Out => return None,
        }
    }
    let parsed = match emu.pop() {
        Value::Str(text) => parse_float(width, &text.to_string()?, styles)?,
        // `Parse(null)` throws ArgumentNullException; `TryParse(null)` fails.
        Value::Null => Err(()),
        _ => return None,
    };
    match out {
        Some(out) => {
            let (ok, v) = match parsed {
                Ok(v) => (true, v),
                Err(()) => (false, 0.0),
            };
            write_ref(emu, &out, float_value(width, v))?;
            emu.push(Value::I32(ok as i32));
        }
        // A failed `Parse` throws FormatException.
        None => emu.push(float_value(width, parsed.ok()?)),
    }
    Some(())
}

/// Parses `text` as a float of `width` under `styles` and the invariant
/// culture. `Some(Err(()))` where .NET reports a failure; `None` where the
/// answer depends on what isn't modeled: thousands separators, currency,
/// parentheses, a trailing sign, non-ASCII text, or styles .NET rejects for
/// floats (hex).
pub(crate) fn parse_float(
    width: FloatWidth,
    text: &str,
    styles: NumberStyles,
) -> Option<Result<f64, ()>> {
    let valid = NumberStyles::ALLOW_LEADING_WHITE
        | NumberStyles::ALLOW_TRAILING_WHITE
        | NumberStyles::ALLOW_LEADING_SIGN
        | NumberStyles::ALLOW_TRAILING_SIGN
        | NumberStyles::ALLOW_PARENTHESES
        | NumberStyles::ALLOW_DECIMAL_POINT
        | NumberStyles::ALLOW_THOUSANDS
        | NumberStyles::ALLOW_EXPONENT
        | NumberStyles::ALLOW_CURRENCY_SYMBOL;
    if styles.0 & !valid != 0 || !text.is_ascii() {
        return None;
    }
    let mut rest = text;
    if styles.has(NumberStyles::ALLOW_LEADING_WHITE) {
        rest = rest.trim_start_matches(is_number_white);
    }
    // Trailing NUL characters after the number are ignored.
    rest = rest.trim_end_matches('\0');
    if styles.has(NumberStyles::ALLOW_TRAILING_WHITE) {
        rest = rest.trim_end_matches(is_number_white);
    }
    if plain_number(rest, styles) {
        // Rust reads this grammar, rounds correctly, and overflows to
        // infinity, as .NET does.
        return Some(Ok(match width {
            FloatWidth::R4 => f64::from(rest.parse::<f32>().ok()?),
            FloatWidth::R8 => rest.parse::<f64>().ok()?,
        }));
    }
    let unmodeled = NumberStyles::ALLOW_TRAILING_SIGN
        | NumberStyles::ALLOW_PARENTHESES
        | NumberStyles::ALLOW_CURRENCY_SYMBOL;
    if styles.0 & unmodeled != 0 || styles.has(NumberStyles::ALLOW_THOUSANDS) && text.contains(',')
    {
        return None;
    }
    Some(special(text).ok_or(()))
}

/// Whether `text` is `[sign] digits [. digits] [e [sign] digits]` with at least
/// one mantissa digit, each part allowed by `styles`.
fn plain_number(text: &str, styles: NumberStyles) -> bool {
    let bytes = text.as_bytes();
    let mut at = 0;
    let digits = |at: &mut usize| {
        let start = *at;
        while bytes.get(*at).is_some_and(u8::is_ascii_digit) {
            *at += 1;
        }
        *at - start
    };
    if styles.has(NumberStyles::ALLOW_LEADING_SIGN) && matches!(bytes.first(), Some(b'+' | b'-')) {
        at += 1;
    }
    let mut mantissa = digits(&mut at);
    if styles.has(NumberStyles::ALLOW_DECIMAL_POINT) && bytes.get(at) == Some(&b'.') {
        at += 1;
        mantissa += digits(&mut at);
    }
    if mantissa == 0 {
        return false;
    }
    if styles.has(NumberStyles::ALLOW_EXPONENT) && matches!(bytes.get(at), Some(b'e' | b'E')) {
        let mut exponent = at + 1;
        if matches!(bytes.get(exponent), Some(b'+' | b'-')) {
            exponent += 1;
        }
        if digits(&mut exponent) > 0 {
            at = exponent;
        }
    }
    at == bytes.len()
}

/// .NET's invariant spellings of the special values, read after a number
/// failed to parse: `Infinity`, `-Infinity` and `NaN` in any case, with white
/// space around them, and `+Infinity`, `+NaN` and `-NaN`.
fn special(text: &str) -> Option<f64> {
    let trimmed = text.trim_matches(is_number_white).to_ascii_lowercase();
    match trimmed.as_str() {
        "infinity" | "+infinity" => Some(f64::INFINITY),
        "-infinity" => Some(f64::NEG_INFINITY),
        "nan" | "+nan" | "-nan" => Some(f64::NAN),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const R4: FloatWidth = FloatWidth::R4;
    const R8: FloatWidth = FloatWidth::R8;
    const DEFAULT: NumberStyles = NumberStyles::FLOAT_AND_THOUSANDS;

    fn text(width: FloatWidth, v: f64, format: &str) -> Option<String> {
        format_float(width, v, format)
    }

    #[test]
    fn round_trip_text_where_dotnet_writes_no_exponent() {
        assert_eq!(text(R8, 1.5, ""), Some("1.5".into()));
        assert_eq!(text(R8, 1.0, "G"), Some("1".into()));
        assert_eq!(text(R8, -0.0, ""), Some("-0".into()));
        assert_eq!(text(R8, 0.1, "R"), Some("0.1".into()));
        assert_eq!(text(R8, 1e16, ""), Some("10000000000000000".into()));
        assert_eq!(text(R8, 1e-4, ""), Some("0.0001".into()));
        assert_eq!(text(R4, f64::from(0.1f32), ""), Some("0.1".into()));
        assert_eq!(text(R4, 123456789.0, ""), Some("123456790".into()));
        assert_eq!(text(R8, f64::NEG_INFINITY, ""), Some("-Infinity".into()));
        assert_eq!(text(R8, f64::NAN, "F2"), Some("NaN".into()));
        // .NET writes these with an exponent.
        assert_eq!(text(R8, 1e17, ""), None);
        assert_eq!(text(R8, 9.9e-5, ""), None);
        assert_eq!(text(R4, 1e9, ""), None);
        assert_eq!(text(R4, f64::from(1e-5f32), ""), None);
        // Unmodeled or invalid formats.
        assert_eq!(text(R8, 1.5, "G5"), None);
        assert_eq!(text(R8, 1.5, "E2"), None);
        assert_eq!(text(R8, 1.5, "N"), None);
        assert_eq!(text(R8, 1.5, "X"), None);
    }

    #[test]
    fn fixed_point_writes_the_exact_expansion() {
        assert_eq!(text(R8, 1.5, "F"), Some("1.50".into()));
        assert_eq!(text(R8, 0.125, "F2"), Some("0.12".into()));
        assert_eq!(text(R8, 0.375, "F2"), Some("0.38".into()));
        assert_eq!(text(R8, 2.5, "F0"), Some("2".into()));
        assert_eq!(text(R8, -0.001, "F2"), Some("-0.00".into()));
        assert_eq!(text(R8, 0.1, "F20"), Some("0.10000000000000000555".into()));
        assert_eq!(
            text(R4, f64::from(0.1f32), "F10"),
            Some("0.1000000015".into())
        );
    }

    #[test]
    fn parsing_follows_the_styles_and_special_spellings() {
        let parse = |text| parse_float(R8, text, DEFAULT);
        assert_eq!(parse("  -1.5 "), Some(Ok(-1.5)));
        assert_eq!(parse("1e3"), Some(Ok(1000.0)));
        assert_eq!(parse(".5"), Some(Ok(0.5)));
        assert_eq!(parse("5."), Some(Ok(5.0)));
        assert_eq!(parse("1.5\0"), Some(Ok(1.5)));
        assert_eq!(parse("1e400"), Some(Ok(f64::INFINITY)));
        assert_eq!(parse("INFINITY"), Some(Ok(f64::INFINITY)));
        assert_eq!(parse(" -Infinity "), Some(Ok(f64::NEG_INFINITY)));
        assert!(parse("-nan").unwrap().unwrap().is_nan());
        for bad in [
            "inf", "", ".", "1.5e", "1e+", "0x10", "1_0", "--1", "1.5\0 ", "NaN\0",
        ] {
            assert_eq!(parse(bad), Some(Err(())), "{bad:?}");
        }
        // Thousands separators and non-ASCII text aren't modeled.
        assert_eq!(parse("1,000"), None);
        assert_eq!(parse("\u{a0}1"), None);
        // Without AllowDecimalPoint a point fails; the specials parse whatever
        // the styles.
        assert_eq!(parse_float(R8, "1.5", NumberStyles::INTEGER), Some(Err(())));
        assert_eq!(
            parse_float(R8, " Infinity", NumberStyles(0)),
            Some(Ok(f64::INFINITY))
        );
        // Hex is rejected for floats.
        assert_eq!(parse_float(R8, "1", NumberStyles(0x200)), None);
        // `Single` rounds once, straight to `f32`.
        assert_eq!(
            parse_float(R4, "3.4028236e38", DEFAULT),
            Some(Ok(f64::INFINITY))
        );
    }
}
