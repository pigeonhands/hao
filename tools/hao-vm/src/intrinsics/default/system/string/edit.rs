//! Trimming, padding, `Remove`/`Insert`/`Replace`, `Split` and `Join`.

use hao::dotnet::signature::TypeSig;

use crate::emul::Emulator;
use crate::value::{Value, VmString};

use super::super::super::render::render;
use super::{code_unit, index, pop_str};

/// Which end(s) `Trim*`/`Pad*` work on.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Side {
    Start,
    End,
    Both,
}

/// `char.IsWhiteSpace` on a code unit; a surrogate is never white space.
pub(super) fn white(unit: u16) -> bool {
    char::from_u32(unit.into()).is_some_and(char::is_whitespace)
}

/// The code units of a `char[]` argument; `None` for a null array.
fn char_array(value: &Value) -> Option<Option<Vec<u16>>> {
    match value {
        Value::Null => Some(None),
        Value::Array(items) => Some(Some(
            items
                .borrow()
                .iter()
                .map(code_unit)
                .collect::<Option<_>>()?,
        )),
        _ => None,
    }
}

fn char_array_type() -> TypeSig {
    TypeSig::sz_array(TypeSig::CHAR)
}

fn trim_units(text: &[u16], side: Side, strip: impl Fn(u16) -> bool) -> &[u16] {
    let mut start = 0;
    let mut end = text.len();
    if side != Side::End {
        while start < end && strip(text[start]) {
            start += 1;
        }
    }
    if side != Side::Start {
        while end > start && strip(text[end - 1]) {
            end -= 1;
        }
    }
    &text[start..end]
}

/// `Trim`/`TrimStart`/`TrimEnd`: white space, one `char`, or a `char[]` set (a
/// null or empty set means white space).
pub(super) fn trim(side: Side, emu: &mut Emulator, params: &[TypeSig]) -> Option<Value> {
    let set: Option<Vec<u16>> = match params {
        [] => None,
        [p] if *p == TypeSig::CHAR => Some(vec![code_unit(&emu.pop())?]),
        [p] if *p == char_array_type() => char_array(&emu.pop())?.filter(|s| !s.is_empty()),
        _ => return None,
    };
    let text = pop_str(emu)?;
    let trimmed = match &set {
        Some(set) => trim_units(text.units(), side, |u| set.contains(&u)),
        None => trim_units(text.units(), side, white),
    };
    Some(Value::Str(VmString::from_units(trimmed)))
}

/// `PadLeft`/`PadRight(totalWidth[, char])`.
pub(super) fn pad(side: Side, emu: &mut Emulator, params: &[TypeSig]) -> Option<Value> {
    let fill = match params {
        [w] if *w == TypeSig::INT32 => u16::from(b' '),
        [w, c] if *w == TypeSig::INT32 && *c == TypeSig::CHAR => code_unit(&emu.pop())?,
        _ => return None,
    };
    let width = index(&emu.pop())?;
    // The result is charged when it is returned; refuse an outsized one
    // before building it.
    emu.can_allocate(width)?;
    let text = pop_str(emu)?;
    let padding = vec![fill; width.saturating_sub(text.len())];
    let padded = if side == Side::Start {
        [&padding, text.units()].concat()
    } else {
        [text.units(), &padding].concat()
    };
    Some(Value::Str(VmString::from_units(padded)))
}

/// `Remove(start)` / `Remove(start, count)`.
pub(super) fn remove(emu: &mut Emulator, params: &[TypeSig]) -> Option<Value> {
    if params.is_empty() || params.len() > 2 || params.iter().any(|p| *p != TypeSig::INT32) {
        return None;
    }
    let args = emu.pop_many(params.len());
    let text = pop_str(emu)?;
    let text = text.units();
    let start = index(&args[0])?;
    let end = match args.get(1) {
        Some(count) => start.checked_add(index(count)?)?,
        // `Remove(Length)` is an error on .NET Framework but not on .NET Core.
        None if start < text.len() => text.len(),
        None => return None,
    };
    let kept = [text.get(..start)?, text.get(end..)?].concat();
    Some(Value::Str(VmString::from_units(kept)))
}

/// `Insert(start, value)`.
pub(super) fn insert(emu: &mut Emulator, params: &[TypeSig]) -> Option<Value> {
    if params != [TypeSig::INT32, TypeSig::STRING] {
        return None;
    }
    let value = pop_str(emu)?;
    let start = index(&emu.pop())?;
    let text = pop_str(emu)?;
    let text = text.units();
    let joined = [text.get(..start)?, value.units(), &text[start..]].concat();
    Some(Value::Str(VmString::from_units(joined)))
}

/// `Replace(string, string)` (ordinal) and `Replace(char, char)`.
pub(super) fn replace(emu: &mut Emulator, params: &[TypeSig]) -> Option<Value> {
    if params == [TypeSig::CHAR, TypeSig::CHAR] {
        let to = code_unit(&emu.pop())?;
        let from = code_unit(&emu.pop())?;
        let text: Vec<u16> = pop_str(emu)?
            .units()
            .iter()
            .map(|&u| if u == from { to } else { u })
            .collect();
        return Some(Value::Str(VmString::from_units(text)));
    }
    if params != [TypeSig::STRING, TypeSig::STRING] {
        return None;
    }
    let to = match emu.pop() {
        Value::Str(s) => s,
        Value::Null => VmString::default(),
        _ => return None,
    };
    // A null or empty old value throws.
    let from = pop_str(emu)?;
    if from.is_empty() {
        return None;
    }
    let text = pop_str(emu)?;
    let (text, from, to) = (text.units(), from.units(), to.units());
    // Refuse an outsized result before building it.
    let grown = occurrences(text, from).len() * to.len().saturating_sub(from.len());
    emu.can_allocate(text.len() + grown)?;
    Some(Value::Str(VmString::from_units(replace_units(
        text, from, to,
    ))))
}

/// `text` with each non-overlapping occurrence of the non-empty `from`,
/// scanning left to right, replaced by `to`: an ordinal `Replace`.
pub(crate) fn replace_units(text: &[u16], from: &[u16], to: &[u16]) -> Vec<u16> {
    let mut replaced = Vec::with_capacity(text.len());
    let mut copied_to = 0;
    for at in occurrences(text, from) {
        replaced.extend(&text[copied_to..at]);
        replaced.extend(to);
        copied_to = at + from.len();
    }
    replaced.extend(&text[copied_to..]);
    replaced
}

/// The start of each non-overlapping occurrence of the non-empty `needle` in
/// `text`, scanning left to right.
fn occurrences(text: &[u16], needle: &[u16]) -> Vec<usize> {
    let mut found = Vec::new();
    let mut at = 0;
    while at + needle.len() <= text.len() {
        if text[at..].starts_with(needle) {
            found.push(at);
            at += needle.len();
        } else {
            at += 1;
        }
    }
    found
}

/// What a `Split` call splits on.
enum Separators {
    WhiteSpace,
    Units(Vec<u16>),
    Strings(Vec<Vec<u16>>),
    /// A null or empty single string separator: the text isn't split.
    None,
}

/// `Split` by `char`, `char[]`, `string` or `string[]`, with optional
/// `StringSplitOptions` (`RemoveEmptyEntries`, `TrimEntries`). The overloads
/// with a maximum count bail.
pub(super) fn split(emu: &mut Emulator, params: &[TypeSig]) -> Option<Value> {
    let (separator_type, has_options) = match params {
        [s] => (s, false),
        [s, TypeSig::ValueType(_)] => (s, true),
        _ => return None,
    };
    let options = if has_options { emu.pop().as_i32()? } else { 0 };
    const REMOVE_EMPTY: i32 = 1;
    const TRIM: i32 = 2;
    if options & !(REMOVE_EMPTY | TRIM) != 0 {
        return None;
    }
    let separator = emu.pop();
    let separators = if *separator_type == TypeSig::CHAR {
        Separators::Units(vec![code_unit(&separator)?])
    } else if *separator_type == char_array_type() {
        match char_array(&separator)? {
            Some(set) if !set.is_empty() => Separators::Units(set),
            _ => Separators::WhiteSpace,
        }
    } else if *separator_type == TypeSig::STRING {
        match separator {
            Value::Str(s) if !s.is_empty() => Separators::Strings(vec![s.units().to_vec()]),
            Value::Str(_) | Value::Null => Separators::None,
            _ => return None,
        }
    } else if *separator_type == TypeSig::sz_array(TypeSig::STRING) {
        match separator {
            Value::Null => Separators::WhiteSpace,
            Value::Array(items) if items.borrow().is_empty() => Separators::WhiteSpace,
            Value::Array(items) => {
                let mut list = Vec::new();
                for item in items.borrow().iter() {
                    match item {
                        Value::Str(s) if !s.is_empty() => list.push(s.units().to_vec()),
                        Value::Str(_) | Value::Null => {}
                        _ => return None,
                    }
                }
                Separators::Strings(list)
            }
            _ => return None,
        }
    } else {
        return None;
    };
    let text = pop_str(emu)?;
    let text = text.units();

    // The [start, end) ranges between separators.
    let mut pieces = Vec::new();
    let mut piece_start = 0;
    let mut i = 0;
    while i < text.len() {
        let matched = match &separators {
            Separators::WhiteSpace => white(text[i]).then_some(1),
            Separators::Units(set) => set.contains(&text[i]).then_some(1),
            // The first listed separator that matches here wins.
            Separators::Strings(list) => {
                list.iter().find(|s| text[i..].starts_with(s)).map(Vec::len)
            }
            Separators::None => None,
        };
        match matched {
            Some(len) => {
                pieces.push(&text[piece_start..i]);
                i += len;
                piece_start = i;
            }
            None => i += 1,
        }
    }
    pieces.push(&text[piece_start..]);

    let mut out = Vec::new();
    for piece in pieces {
        let piece = if options & TRIM != 0 {
            trim_units(piece, Side::Both, white)
        } else {
            piece
        };
        if options & REMOVE_EMPTY != 0 && piece.is_empty() {
            continue;
        }
        out.push(Value::Str(VmString::from_units(piece)));
    }
    Some(Value::array(Some(TypeSig::STRING), out))
}

/// `Join(string or char separator, string[] or object[] values)`.
pub(super) fn join(emu: &mut Emulator, params: &[TypeSig]) -> Option<Value> {
    let [separator_type, TypeSig::SzArray(elem)] = params else {
        return None;
    };
    let Value::Array(items) = emu.pop() else {
        // A null array throws ArgumentNullException.
        return None;
    };
    let separator = emu.pop();
    let separator = if *separator_type == TypeSig::CHAR {
        VmString::from_units([code_unit(&separator)?])
    } else if *separator_type == TypeSig::STRING {
        render(&separator, separator_type)?
    } else {
        return None;
    };
    let items = items.borrow();
    // .NET Framework's `Join(string, object[])` returns "" when the first
    // element is null; .NET Core doesn't.
    if **elem == TypeSig::OBJECT && items.first() == Some(&Value::Null) {
        return None;
    }
    let parts: Vec<VmString> = items
        .iter()
        .map(|item| render(item, elem))
        .collect::<Option<_>>()?;
    let mut joined = Vec::new();
    for (position, part) in parts.iter().enumerate() {
        if position > 0 {
            joined.extend(separator.units());
        }
        joined.extend(part.units());
    }
    Some(Value::Str(VmString::from_units(joined)))
}
