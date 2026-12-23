//! `ToString`, `Parse` and `TryParse` on every integer type: `SByte`/`Byte`,
//! `Int16`/`UInt16`, `Int32`/`UInt32` and `Int64`/`UInt64`.
//!
//! The overloads of a name share one implementation, so the call's own
//! parameter types pick the shape (format string, `NumberStyles`, provider,
//! `out`). A shape outside those (a `ReadOnlySpan<char>` overload) bails.
//! Formatting and parsing follow the invariant culture.

use hao::dotnet::il::MemberToken;
use hao::dotnet::signature::TypeSig;

use crate::emul::Emulator;
use crate::value::Value;

use super::super::{pop_deref, write_ref};

/// An integer type, by its width and signedness.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Kind {
    I8,
    U8,
    I16,
    U16,
    I32,
    U32,
    I64,
    U64,
}

/// Which of an integer type's members a method is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Member {
    ToString,
    Parse,
    TryParse,
}

/// Maps one of the integer catalog enums (they share variant names) to its
/// [`Member`].
macro_rules! member_of {
    ($methods:ident, $m:expr) => {
        match $m {
            $methods::ToString
            | $methods::ToStringFormat
            | $methods::ToStringProvider
            | $methods::ToStringFormatProvider => {
                $crate::intrinsics::default::system::integer::Member::ToString
            }
            $methods::Parse
            | $methods::ParseStyles
            | $methods::ParseProvider
            | $methods::ParseStylesProvider => {
                $crate::intrinsics::default::system::integer::Member::Parse
            }
            $methods::TryParse | $methods::TryParseStyles => {
                $crate::intrinsics::default::system::integer::Member::TryParse
            }
        }
    };
}
pub(super) use member_of;

impl Kind {
    pub(super) fn bits(self) -> u32 {
        match self {
            Kind::I8 | Kind::U8 => 8,
            Kind::I16 | Kind::U16 => 16,
            Kind::I32 | Kind::U32 => 32,
            Kind::I64 | Kind::U64 => 64,
        }
    }

    pub(super) fn signed(self) -> bool {
        matches!(self, Kind::I8 | Kind::I16 | Kind::I32 | Kind::I64)
    }

    pub(super) fn range(self) -> (i128, i128) {
        let bits = self.bits();
        if self.signed() {
            (-(1i128 << (bits - 1)), (1i128 << (bits - 1)) - 1)
        } else {
            (0, (1i128 << bits) - 1)
        }
    }

    /// The number a stack value holds, read as this type: a `uint` lives on
    /// the stack as its 32 bits, a `byte` argument is the low 8 bits of an
    /// `int32`.
    pub(super) fn number(self, raw: i64) -> i128 {
        let bits = self.bits_of(raw);
        if self.signed() && bits >> (self.bits() - 1) != 0 {
            i128::from(bits) - (1i128 << self.bits())
        } else {
            i128::from(bits)
        }
    }

    /// The two's complement bits of `raw` at this type's width.
    pub(super) fn bits_of(self, raw: i64) -> u64 {
        let width = self.bits();
        if width == 64 {
            raw as u64
        } else {
            (raw as u64) & ((1u64 << width) - 1)
        }
    }

    /// The stack value for an in-range `number`.
    pub(super) fn value(self, number: i128) -> Value {
        match self {
            Kind::I64 | Kind::U64 => Value::I64(number as i64),
            Kind::I8 | Kind::U8 | Kind::I16 | Kind::U16 | Kind::I32 | Kind::U32 => {
                Value::I32(number as i32)
            }
        }
    }

    /// `number` if this type can hold it.
    pub(super) fn checked(self, number: i128) -> Option<Value> {
        let (min, max) = self.range();
        (min..=max).contains(&number).then(|| self.value(number))
    }
}

/// One parameter of a `ToString`/`Parse`/`TryParse` overload, of an integer
/// or a floating-point type.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Param {
    Str,
    /// `NumberStyles`, the only value-type parameter these overloads declare.
    Styles,
    /// `IFormatProvider`.
    Provider,
    Out,
}

/// The shape of a `ToString`/`Parse`/`TryParse` overload; `None` for one
/// these don't model (a `ReadOnlySpan<char>` parameter).
pub(super) fn params(callee: &MemberToken) -> Option<Vec<Param>> {
    callee.with_method_sig(|sig| {
        sig.params
            .iter()
            .map(|p| match p {
                p if *p == TypeSig::STRING => Some(Param::Str),
                TypeSig::ValueType(_) => Some(Param::Styles),
                TypeSig::Class(_) => Some(Param::Provider),
                TypeSig::ByRef(_) => Some(Param::Out),
                _ => None,
            })
            .collect()
    })?
}

/// `member` of the integer type `kind`.
pub(super) fn call(
    kind: Kind,
    member: Member,
    emu: &mut Emulator,
    callee: &MemberToken,
) -> Option<()> {
    match member {
        Member::ToString => to_string(kind, emu, callee),
        Member::Parse => parse(kind, emu, callee, false),
        Member::TryParse => parse(kind, emu, callee, true),
    }
}

fn to_string(kind: Kind, emu: &mut Emulator, callee: &MemberToken) -> Option<()> {
    let mut format = Value::Null;
    for param in params(callee)?.iter().rev() {
        let arg = emu.pop();
        match param {
            Param::Provider => {}
            Param::Str => format = arg,
            Param::Styles | Param::Out => return None,
        }
    }
    // The receiver is the integer or, for an instance call, its address.
    let raw = pop_deref(emu).as_i64()?;
    let text = match format {
        Value::Null => format_integer(kind, raw, "")?,
        Value::Str(f) => format_integer(kind, raw, &f.to_string()?)?,
        _ => return None,
    };
    emu.push(Value::Str(text.into()));
    Some(())
}

/// Renders `raw` for a standard numeric format: empty/`G` (decimal), `D[n]`
/// (decimal, zero-padded to `n` digits) or `X[n]`/`x[n]` (the type's two's
/// complement bits in hex). `None` for any other format: a custom pattern or
/// a culture-dependent one such as `N`.
pub(crate) fn format_integer(kind: Kind, raw: i64, format: &str) -> Option<String> {
    let number = kind.number(raw);
    let mut chars = format.chars();
    let Some(spec) = chars.next() else {
        return Some(number.to_string());
    };
    let precision = match chars.as_str() {
        "" => 0,
        digits => digits
            .parse::<usize>()
            .ok()
            .filter(|p| *p <= 999 && digits.bytes().all(|b| b.is_ascii_digit()))?,
    };
    Some(match spec {
        'G' | 'g' if precision == 0 => number.to_string(),
        'D' | 'd' => {
            let digits = format!("{:0>precision$}", number.unsigned_abs());
            if number < 0 {
                format!("-{digits}")
            } else {
                digits
            }
        }
        'X' => format!("{:0>precision$X}", kind.bits_of(raw)),
        'x' => format!("{:0>precision$x}", kind.bits_of(raw)),
        _ => return None,
    })
}

fn parse(kind: Kind, emu: &mut Emulator, callee: &MemberToken, try_parse: bool) -> Option<()> {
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
    let mut styles = NumberStyles::INTEGER;
    for param in shape[1..].iter().rev() {
        let arg = emu.pop();
        match param {
            Param::Provider => {}
            Param::Styles => styles = NumberStyles(arg.as_i32()? as u32),
            Param::Str | Param::Out => return None,
        }
    }
    let parsed = match emu.pop() {
        Value::Str(text) => parse_integer(kind, &text.to_string()?, styles)?,
        // `Parse(null)` throws ArgumentNullException; `TryParse(null)` fails.
        Value::Null => Err(()),
        _ => return None,
    };
    match out {
        Some(out) => {
            let (ok, number) = match parsed {
                Ok(n) => (true, n),
                Err(()) => (false, 0),
            };
            write_ref(emu, &out, kind.value(number))?;
            emu.push(Value::I32(ok as i32));
        }
        // A failed `Parse` throws FormatException or OverflowException.
        None => emu.push(kind.value(parsed.ok()?)),
    }
    Some(())
}

/// `System.Globalization.NumberStyles` flags.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct NumberStyles(pub(crate) u32);

impl NumberStyles {
    pub(super) const ALLOW_LEADING_WHITE: u32 = 0x1;
    pub(super) const ALLOW_TRAILING_WHITE: u32 = 0x2;
    pub(super) const ALLOW_LEADING_SIGN: u32 = 0x4;
    pub(super) const ALLOW_TRAILING_SIGN: u32 = 0x8;
    pub(super) const ALLOW_PARENTHESES: u32 = 0x10;
    pub(super) const ALLOW_DECIMAL_POINT: u32 = 0x20;
    pub(super) const ALLOW_THOUSANDS: u32 = 0x40;
    pub(super) const ALLOW_EXPONENT: u32 = 0x80;
    pub(super) const ALLOW_CURRENCY_SYMBOL: u32 = 0x100;
    pub(super) const ALLOW_HEX_SPECIFIER: u32 = 0x200;
    /// `NumberStyles.Integer`, the default of the overloads without a style.
    pub(crate) const INTEGER: Self =
        Self(Self::ALLOW_LEADING_WHITE | Self::ALLOW_TRAILING_WHITE | Self::ALLOW_LEADING_SIGN);

    /// `NumberStyles.Float | NumberStyles.AllowThousands`, the default of the
    /// floating-point overloads without a style.
    pub(crate) const FLOAT_AND_THOUSANDS: Self = Self(
        Self::INTEGER.0 | Self::ALLOW_DECIMAL_POINT | Self::ALLOW_EXPONENT | Self::ALLOW_THOUSANDS,
    );

    pub(super) fn has(self, flag: u32) -> bool {
        self.0 & flag != 0
    }
}

/// Parses `text` as `kind` under `styles`. `None` if the styles ask for
/// something not modeled (thousands separators, a decimal point, currency,
/// parentheses, trailing sign, exponent); `Some(Err(()))` where .NET reports a
/// format or overflow failure.
pub(crate) fn parse_integer(
    kind: Kind,
    text: &str,
    styles: NumberStyles,
) -> Option<Result<i128, ()>> {
    let supported = NumberStyles::ALLOW_LEADING_WHITE
        | NumberStyles::ALLOW_TRAILING_WHITE
        | NumberStyles::ALLOW_LEADING_SIGN
        | NumberStyles::ALLOW_HEX_SPECIFIER;
    if styles.0 & !supported != 0 {
        return None;
    }
    let hex = styles.has(NumberStyles::ALLOW_HEX_SPECIFIER);
    if hex && styles.has(NumberStyles::ALLOW_LEADING_SIGN) {
        // An invalid combination: .NET throws ArgumentException.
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
    Some(if hex {
        parse_hex(kind, rest)
    } else {
        parse_decimal(kind, rest, styles.has(NumberStyles::ALLOW_LEADING_SIGN))
    })
}

/// Number parsing treats only U+0009..U+000D and space as white space.
pub(super) fn is_number_white(c: char) -> bool {
    matches!(c, '\t'..='\r' | ' ')
}

fn parse_hex(kind: Kind, digits: &str) -> Result<i128, ()> {
    if digits.is_empty() {
        return Err(());
    }
    let mut bits: u128 = 0;
    for c in digits.chars() {
        bits = (bits << 4) | u128::from(c.to_digit(16).ok_or(())?);
        if bits >> kind.bits() != 0 {
            return Err(());
        }
    }
    // The digits are the type's bits: `FFFFFFFF` is -1 as an Int32.
    let bits = bits as i128;
    Ok(if kind.signed() && bits >> (kind.bits() - 1) != 0 {
        bits - (1i128 << kind.bits())
    } else {
        bits
    })
}

fn parse_decimal(kind: Kind, text: &str, allow_sign: bool) -> Result<i128, ()> {
    let (negative, digits) = match text.as_bytes().first() {
        Some(b'-') if allow_sign => (true, &text[1..]),
        Some(b'+') if allow_sign => (false, &text[1..]),
        _ => (false, text),
    };
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(());
    }
    let mut magnitude: i128 = 0;
    for b in digits.bytes() {
        magnitude = magnitude * 10 + i128::from(b - b'0');
        if magnitude > 1 << 64 {
            return Err(());
        }
    }
    let number = if negative { -magnitude } else { magnitude };
    let (min, max) = kind.range();
    if (min..=max).contains(&number) {
        Ok(number)
    } else {
        Err(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const INT: NumberStyles = NumberStyles::INTEGER;
    const HEX: NumberStyles = NumberStyles(0x203);

    #[test]
    fn decimal_parsing_follows_number_styles_integer() {
        assert_eq!(parse_integer(Kind::I32, " -42 ", INT), Some(Ok(-42)));
        assert_eq!(parse_integer(Kind::I32, "+7\0\0", INT), Some(Ok(7)));
        assert_eq!(parse_integer(Kind::I32, "7\0 ", INT), Some(Err(())));
        assert_eq!(parse_integer(Kind::I32, "2147483648", INT), Some(Err(())));
        assert_eq!(
            parse_integer(Kind::I32, "-2147483648", INT),
            Some(Ok(-2147483648))
        );
        assert_eq!(parse_integer(Kind::U8, "256", INT), Some(Err(())));
        assert_eq!(parse_integer(Kind::U32, "-0", INT), Some(Ok(0)));
        assert_eq!(parse_integer(Kind::U32, "-1", INT), Some(Err(())));
        assert_eq!(parse_integer(Kind::I32, "1_000", INT), Some(Err(())));
        assert_eq!(parse_integer(Kind::I32, "", INT), Some(Err(())));
        assert_eq!(parse_integer(Kind::I32, "-", INT), Some(Err(())));
        // NumberStyles.None: no white space, no sign.
        assert_eq!(
            parse_integer(Kind::I32, " 1", NumberStyles(0)),
            Some(Err(()))
        );
        // AllowThousands is not modeled.
        assert_eq!(parse_integer(Kind::I32, "1,000", NumberStyles(0x47)), None);
    }

    #[test]
    fn hex_parsing_reads_the_types_bits() {
        assert_eq!(parse_integer(Kind::I32, "FFFFFFFF", HEX), Some(Ok(-1)));
        assert_eq!(
            parse_integer(Kind::U32, "ffffffff", HEX),
            Some(Ok(0xFFFF_FFFF))
        );
        assert_eq!(parse_integer(Kind::I32, "1FFFFFFFF", HEX), Some(Err(())));
        assert_eq!(parse_integer(Kind::U8, " 7f ", HEX), Some(Ok(0x7F)));
        assert_eq!(parse_integer(Kind::I32, "0x10", HEX), Some(Err(())));
    }

    #[test]
    fn standard_formats() {
        assert_eq!(format_integer(Kind::I32, -5, ""), Some("-5".into()));
        assert_eq!(format_integer(Kind::I32, -5, "D4"), Some("-0005".into()));
        assert_eq!(format_integer(Kind::I32, -1, "X"), Some("FFFFFFFF".into()));
        assert_eq!(format_integer(Kind::U8, 10, "x2"), Some("0a".into()));
        assert_eq!(
            format_integer(Kind::I64, -1, "X"),
            Some("FFFFFFFFFFFFFFFF".into())
        );
        // A uint above int.MaxValue sits on the stack as negative 32 bits.
        assert_eq!(format_integer(Kind::U32, -1, ""), Some("4294967295".into()));
        assert_eq!(format_integer(Kind::I32, 5, "N0"), None);
        assert_eq!(format_integer(Kind::I32, 5, "0000"), None);
    }
}
