//! `decimal.Parse` in the invariant culture with `NumberStyles.Number`: white
//! space around, a sign before or after, `,` between digits of the integer
//! part and one `.`. Digits past what a `decimal` holds round, half to even.

use std::str::FromStr;

use rust_decimal::Decimal;

/// Why text isn't a `decimal`.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum ParseFailure {
    /// Not a number in this style: `FormatException`.
    Format,
    /// A number too large: `OverflowException`.
    Overflow,
}

pub(super) fn parse(text: &str) -> Result<Decimal, ParseFailure> {
    // Number parsing treats only U+0009..U+000D and space as white space.
    let text = text.trim_matches(|c| matches!(c, '\t'..='\r' | ' '));
    let (leading, text) = match text.as_bytes().first() {
        Some(b'+') => (Some(false), &text[1..]),
        Some(b'-') => (Some(true), &text[1..]),
        _ => (None, text),
    };
    let (trailing, text) = match text.as_bytes().last() {
        Some(b'+') => (Some(false), &text[..text.len() - 1]),
        Some(b'-') => (Some(true), &text[..text.len() - 1]),
        _ => (None, text),
    };
    let negative = match (leading, trailing) {
        (Some(_), Some(_)) => return Err(ParseFailure::Format),
        (Some(sign), None) | (None, Some(sign)) => sign,
        (None, None) => false,
    };
    let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
    let whole: String = whole.chars().filter(|&c| c != ',').collect();
    let digits = |part: &str| part.bytes().all(|b| b.is_ascii_digit());
    // A `,` may only stand between digits of the integer part.
    if text.starts_with(',')
        || !digits(&whole)
        || !digits(fraction)
        || whole.is_empty() && fraction.is_empty()
    {
        return Err(ParseFailure::Format);
    }
    let whole = whole.trim_start_matches('0');
    let canonical = format!(
        "{}{}.{}",
        if negative { "-" } else { "" },
        if whole.is_empty() { "0" } else { whole },
        if fraction.is_empty() { "0" } else { fraction },
    );
    let mut number = Decimal::from_str(&canonical).map_err(|_| ParseFailure::Overflow)?;
    // `1.` and `1` have no places; `1.0` has one.
    if fraction.is_empty() {
        number = number.trunc();
        number.set_sign_negative(negative);
    }
    Ok(number)
}
