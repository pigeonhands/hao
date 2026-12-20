//! `decimal` to and from `double`, and its bits, computed as .NET computes
//! them: a `double` becomes a `decimal` of at most 15 significant digits, and
//! a `decimal` becomes a `double` by one division.

use rust_decimal::Decimal;

/// The powers of ten .NET divides by, as `double` literals.
const POWERS_OF_TEN: [f64; 29] = [
    1e0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10, 1e11, 1e12, 1e13, 1e14, 1e15, 1e16,
    1e17, 1e18, 1e19, 1e20, 1e21, 1e22, 1e23, 1e24, 1e25, 1e26, 1e27, 1e28,
];

/// The `decimal` .NET makes of `number` (`(decimal)number`,
/// `new decimal(number)`), rounded to `digits` significant digits (15 from a
/// `double`, 7 from a `float`) and without trailing zeros. `None` where .NET
/// throws `OverflowException`: too large, infinite or NaN.
pub(super) fn from_double(number: f64, digits: usize) -> Option<Decimal> {
    if number.is_nan() || number.abs() >= 7.922_816_251_426_434e28 {
        return None;
    }
    // Below 2^-94 nothing reaches half of the 28th place.
    if number.abs() < 2_f64.powi(-94) {
        return Some(Decimal::ZERO);
    }
    // `d.ddd…e±x`, correctly rounded to `digits` significant digits.
    let text = format!("{:.*e}", digits - 1, number.abs());
    let (mantissa, exponent) = text.split_once('e')?;
    let exponent: i32 = exponent.parse().ok()?;
    let digits_only: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    let mut significand: i128 = digits_only.parse().ok()?;
    let mut scale = digits as i32 - 1 - exponent;
    // Fewer places than none: scale the significand up.
    while scale < 0 {
        significand *= 10;
        scale += 1;
    }
    // Trailing zeros go, as .NET drops them.
    while scale > 0 && significand % 10 == 0 {
        significand /= 10;
        scale -= 1;
    }
    // More places than a decimal has: round to 28, half to even.
    if scale > 28 {
        let divisor = 10_i128.checked_pow(scale as u32 - 28)?;
        let (quotient, remainder) = (significand / divisor, significand % divisor);
        let half = divisor / 2;
        significand =
            quotient + i128::from(remainder > half || (remainder == half && quotient % 2 == 1));
        scale = 28;
    }
    let mut value = Decimal::try_from_i128_with_scale(significand, scale as u32).ok()?;
    value.set_sign_negative(number < 0.0);
    Some(value)
}

/// The `double` .NET makes of `number`: its 96-bit integer over a power of
/// ten, in `double` arithmetic.
pub(super) fn to_double(number: &Decimal) -> f64 {
    const TWO_TO_64: f64 = 18_446_744_073_709_551_616.0;
    let [low, mid, high, _] = bits(number);
    let low64 = (u64::from(mid as u32) << 32) | u64::from(low as u32);
    let magnitude = (low64 as f64 + f64::from(high as u32) * TWO_TO_64)
        / POWERS_OF_TEN[number.scale() as usize];
    if number.is_sign_negative() {
        -magnitude
    } else {
        magnitude
    }
}

/// `decimal.GetBits`: the low, middle and high 32 bits of the integer, then
/// the scale (bits 16–23) and the sign (bit 31).
pub(super) fn bits(number: &Decimal) -> [i32; 4] {
    let magnitude = number.mantissa().unsigned_abs();
    let flags = (number.scale() << 16) | (u32::from(number.is_sign_negative()) << 31);
    [
        magnitude as u32 as i32,
        (magnitude >> 32) as u32 as i32,
        (magnitude >> 64) as u32 as i32,
        flags as i32,
    ]
}

/// The `decimal` of `GetBits`'s layout, if the flags are valid: only a scale
/// of at most 28 and a sign set.
pub(super) fn from_bits(parts: [i32; 4]) -> Option<Decimal> {
    let flags = parts[3] as u32;
    let scale = (flags >> 16) & 0xFF;
    if flags & 0x7F00_FFFF != 0 || scale > 28 {
        return None;
    }
    let mut number = Decimal::from_parts(
        parts[0] as u32,
        parts[1] as u32,
        parts[2] as u32,
        false,
        scale,
    );
    number.set_sign_negative(flags >> 31 != 0);
    Some(number)
}

/// `decimal.GetHashCode`: equal numbers hash alike whatever their scale, so
/// the trailing zeros go first.
pub(super) fn hash(number: &Decimal) -> i32 {
    if number.is_zero() {
        return 0;
    }
    let [low, mid, high, flags] = bits(&number.normalize());
    flags ^ high ^ mid ^ low
}
