//! `DateTime.ToString(format)` and `TimeSpan.ToString(format)` for the
//! formats that don't depend on the culture: the round-trip and sortable
//! date patterns, the constant `TimeSpan` pattern and custom formats of
//! numbers. Separators `:` and `/` are the invariant culture's. A format that
//! needs the culture (`ToString()`, `"d"`, month or day names, AM/PM) isn't
//! known; one .NET rejects throws `FormatException`.

use super::calendar::{
    date_from_days, TICKS_PER_DAY, TICKS_PER_HOUR, TICKS_PER_MINUTE, TICKS_PER_SECOND,
};

/// Why a value wasn't formatted.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum NotFormatted {
    /// The text depends on the culture, which the run doesn't know.
    Culture,
    /// .NET rejects the format: `FormatException`.
    Invalid,
}

use NotFormatted::{Culture, Invalid};

/// One piece of a custom format: text copied as is, or a run of one
/// specifier letter (`yyyy` is `('y', 4)`).
enum Piece {
    Literal(String),
    Field(char, usize),
}

/// Splits a custom format into pieces. `fields` are the letters that are
/// specifiers; with `strict`, any other character outside quotes is an error,
/// as `TimeSpan` formats require.
fn tokenize(format: &str, fields: &str, strict: bool) -> Result<Vec<Piece>, NotFormatted> {
    let chars: Vec<char> = format.chars().collect();
    let mut pieces = Vec::new();
    let literal = |pieces: &mut Vec<Piece>, c: char| match pieces.last_mut() {
        Some(Piece::Literal(text)) => text.push(c),
        _ => pieces.push(Piece::Literal(c.to_string())),
    };
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        match c {
            '\'' | '"' => {
                let close = chars[i + 1..].iter().position(|&q| q == c).ok_or(Invalid)?;
                for &q in &chars[i + 1..i + 1 + close] {
                    literal(&mut pieces, q);
                }
                i += close + 2;
            }
            '\\' => {
                literal(&mut pieces, *chars.get(i + 1).ok_or(Invalid)?);
                i += 2;
            }
            // `%c`: the single specifier `c`, where `c` alone would be a
            // standard format.
            '%' => {
                let next = *chars.get(i + 1).filter(|&&n| n != '%').ok_or(Invalid)?;
                if fields.contains(next) {
                    pieces.push(Piece::Field(next, 1));
                } else if strict {
                    return Err(Invalid);
                } else {
                    literal(&mut pieces, next);
                }
                i += 2;
            }
            c if fields.contains(c) => {
                let run = chars[i..].iter().take_while(|&&r| r == c).count();
                pieces.push(Piece::Field(c, run));
                i += run;
            }
            _ if strict => return Err(Invalid),
            c => {
                literal(&mut pieces, c);
                i += 1;
            }
        }
    }
    Ok(pieces)
}

/// The fraction of a second in `fraction_ticks` to `digits` places
/// (`fff`); trimmed of trailing zeros for `FFF`.
fn fraction(fraction_ticks: i64, digits: usize, trim: bool) -> Result<String, NotFormatted> {
    if !(1..=7).contains(&digits) {
        return Err(Invalid);
    }
    let scaled = fraction_ticks / 10_i64.pow(7 - digits as u32);
    let text = format!("{scaled:0digits$}");
    Ok(if trim {
        text.trim_end_matches('0').to_owned()
    } else {
        text
    })
}

/// A UTC offset as `zzz` writes it (`+hh:mm`), or with `width` 1 or 2 as
/// `z` (`+h`) and `zz` (`+hh`).
fn offset(offset_ticks: i64, width: usize) -> String {
    let sign = if offset_ticks < 0 { '-' } else { '+' };
    let magnitude = offset_ticks.unsigned_abs() as i64;
    let hours = magnitude / TICKS_PER_HOUR;
    let minutes = magnitude % TICKS_PER_HOUR / TICKS_PER_MINUTE;
    match width {
        1 => format!("{sign}{hours}"),
        2 => format!("{sign}{hours:02}"),
        _ => format!("{sign}{hours:02}:{minutes:02}"),
    }
}

/// A `DateTime` to format: its ticks, its `DateTimeKind` (0 unspecified,
/// 1 UTC, 2 local) and the local offset that `z` and `K` write.
pub(super) struct DateToFormat {
    pub(super) ticks: i64,
    pub(super) kind: u64,
    pub(super) local_offset_ticks: i64,
}

impl DateToFormat {
    /// The offset `z` writes: none for a UTC time, the local one otherwise.
    fn zone_offset(&self) -> i64 {
        if self.kind == 1 {
            0
        } else {
            self.local_offset_ticks
        }
    }
}

const DAY_NAMES: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTH_NAMES: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// `DateTime.ToString(format)`; no format is the culture's general pattern.
pub(super) fn date_time(date: &DateToFormat, format: Option<&str>) -> Result<String, NotFormatted> {
    let format = format.filter(|f| !f.is_empty()).ok_or(Culture)?;
    let custom = match format {
        "o" | "O" => "yyyy'-'MM'-'dd'T'HH':'mm':'ss'.'fffffffK",
        "s" => "yyyy'-'MM'-'dd'T'HH':'mm':'ss",
        "u" => "yyyy'-'MM'-'dd HH':'mm':'ss'Z'",
        // RFC 1123 always writes English names.
        "r" | "R" => {
            let days = date.ticks / TICKS_PER_DAY;
            let (_, month, _) = date_from_days(days);
            let names = format!(
                "'{}', dd '{}' yyyy HH':'mm':'ss 'GMT'",
                DAY_NAMES[((days + 1) % 7) as usize],
                MONTH_NAMES[month as usize - 1]
            );
            return custom_date_time(date, &names);
        }
        // The culture's own patterns.
        "d" | "D" | "f" | "F" | "g" | "G" | "m" | "M" | "t" | "T" | "y" | "Y" | "U" => {
            return Err(Culture)
        }
        // Not a format at all.
        single if single.chars().count() == 1 => return Err(Invalid),
        custom => custom,
    };
    custom_date_time(date, custom)
}

fn custom_date_time(date: &DateToFormat, format: &str) -> Result<String, NotFormatted> {
    let days = date.ticks / TICKS_PER_DAY;
    let (year, month, day) = date_from_days(days);
    let time_of_day = date.ticks % TICKS_PER_DAY;
    let hour = time_of_day / TICKS_PER_HOUR;
    let minute = time_of_day % TICKS_PER_HOUR / TICKS_PER_MINUTE;
    let second = time_of_day % TICKS_PER_MINUTE / TICKS_PER_SECOND;
    let fraction_ticks = date.ticks % TICKS_PER_SECOND;
    let mut out = String::new();
    for piece in tokenize(format, "yMdhHmsfFtgzK", false)? {
        let (c, n) = match piece {
            Piece::Literal(text) => {
                out.push_str(&text);
                continue;
            }
            Piece::Field(c, n) => (c, n),
        };
        let two = n.min(2);
        match c {
            'y' if n <= 2 => out.push_str(&format!("{:0n$}", year % 100)),
            'y' => out.push_str(&format!("{year:0n$}")),
            'M' if n <= 2 => out.push_str(&format!("{month:0n$}")),
            'd' if n <= 2 => out.push_str(&format!("{day:0n$}")),
            'h' => {
                let hour12 = if hour % 12 == 0 { 12 } else { hour % 12 };
                out.push_str(&format!("{hour12:0two$}"));
            }
            'H' => out.push_str(&format!("{hour:0two$}")),
            'm' => out.push_str(&format!("{minute:0two$}")),
            's' => out.push_str(&format!("{second:0two$}")),
            'f' => out.push_str(&fraction(fraction_ticks, n, false)?),
            'F' => {
                let digits = fraction(fraction_ticks, n, true)?;
                // No digits: a separating `.` before them goes too.
                if digits.is_empty() && out.ends_with('.') {
                    out.pop();
                }
                out.push_str(&digits);
            }
            'z' => out.push_str(&offset(date.zone_offset(), n)),
            'K' => match date.kind {
                0 => {}
                1 => out.push('Z'),
                _ => out.push_str(&offset(date.local_offset_ticks, 3)),
            },
            // Month and day names, AM/PM and the era come from the culture.
            'M' | 'd' | 't' | 'g' => return Err(Culture),
            other => unreachable!("{other} is not a date specifier"),
        }
    }
    Ok(out)
}

/// `TimeSpan.ToString(format)`: the constant format (`c`, `t`, `T`, or none)
/// and custom formats. `g` and `G` write the culture's decimal separator.
pub(super) fn time_span(ticks: i64, format: Option<&str>) -> Result<String, NotFormatted> {
    let magnitude = ticks.unsigned_abs();
    let unit = |per: i64| magnitude / per as u64;
    let days = unit(TICKS_PER_DAY);
    let hours = unit(TICKS_PER_HOUR) % 24;
    let minutes = unit(TICKS_PER_MINUTE) % 60;
    let seconds = unit(TICKS_PER_SECOND) % 60;
    let fraction_ticks = (magnitude % TICKS_PER_SECOND as u64) as i64;
    match format.unwrap_or("") {
        "" | "c" | "t" | "T" => {
            let mut out = String::new();
            if ticks < 0 {
                out.push('-');
            }
            if days != 0 {
                out.push_str(&format!("{days}."));
            }
            out.push_str(&format!("{hours:02}:{minutes:02}:{seconds:02}"));
            if fraction_ticks != 0 {
                out.push_str(&format!(".{fraction_ticks:07}"));
            }
            Ok(out)
        }
        "g" | "G" => Err(Culture),
        single if single.chars().count() == 1 => Err(Invalid),
        custom => {
            let mut out = String::new();
            for piece in tokenize(custom, "dhmsfF", true)? {
                match piece {
                    Piece::Literal(text) => out.push_str(&text),
                    Piece::Field('d', n) if n <= 8 => out.push_str(&format!("{days:0n$}")),
                    Piece::Field('h', n) if n <= 2 => out.push_str(&format!("{hours:0n$}")),
                    Piece::Field('m', n) if n <= 2 => out.push_str(&format!("{minutes:0n$}")),
                    Piece::Field('s', n) if n <= 2 => out.push_str(&format!("{seconds:0n$}")),
                    Piece::Field('f', n) => out.push_str(&fraction(fraction_ticks, n, false)?),
                    Piece::Field('F', n) => out.push_str(&fraction(fraction_ticks, n, true)?),
                    // Too long a run.
                    Piece::Field(_, _) => return Err(Invalid),
                }
            }
            Ok(out)
        }
    }
}
