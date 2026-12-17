//! `String`, including its `char[]` constructors.

use super::*;

// --------------------------------------------------------------- String ------

/// Pops a string receiver/argument, or `None` if it isn't a known string.
pub(super) fn pop_str(emu: &mut Emulator) -> Option<String> {
    match emu.pop() {
        Value::Str(s) => Some(s),
        _ => None,
    }
}

pub(super) fn string_apply(op: Op, emu: &mut Emulator, insn: &Instruction) -> Option<()> {
    match op {
        Op::Concat => {
            // 2 or 3 strings, deepest-first on the stack.
            let n = member_param_count(insn).max(2);
            let mut parts = vec![String::new(); n];
            for slot in parts.iter_mut().rev() {
                *slot = pop_str(emu)?;
            }
            emu.push(Value::Str(parts.concat()));
        }
        Op::IsNullOrEmpty => {
            let empty = match emu.pop() {
                Value::Str(s) => s.is_empty(),
                Value::Null => true,
                _ => return None,
            };
            emu.push(Value::I32(empty as i32));
        }
        Op::StrEquals => {
            let other = pop_str(emu)?;
            let this = pop_str(emu)?;
            emu.push(Value::I32((this == other) as i32));
        }
        Op::StrNotEquals => {
            let other = pop_str(emu)?;
            let this = pop_str(emu)?;
            emu.push(Value::I32((this != other) as i32));
        }
        Op::StrLength => {
            let s = pop_str(emu)?;
            emu.push(Value::I32(s.encode_utf16().count() as i32));
        }
        Op::StrChars => {
            let index = usize::try_from(emu.pop().as_i32()?).ok()?;
            let s = pop_str(emu)?;
            emu.push(Value::I32(s.encode_utf16().nth(index)? as i32));
        }
        Op::Substring => {
            // Substring(start) or Substring(start, len); char-indexed.
            let len = if member_param_count(insn) >= 2 {
                Some(emu.pop().as_i32()?)
            } else {
                None
            };
            let start = usize::try_from(emu.pop().as_i32()?).ok()?;
            let s = pop_str(emu)?;
            let chars: Vec<char> = s.chars().collect();
            let end = match len {
                Some(l) => start + usize::try_from(l).ok()?,
                None => chars.len(),
            };
            emu.push(Value::Str(chars.get(start..end)?.iter().collect()));
        }
        Op::IndexOf => {
            let needle = pop_str(emu)?;
            let s = pop_str(emu)?;
            // Char index of the match, or -1.
            let idx = s
                .find(&needle)
                .map_or(-1, |byte| s[..byte].chars().count() as i32);
            emu.push(Value::I32(idx));
        }
        Op::StartsWith => {
            let p = pop_str(emu)?;
            let s = pop_str(emu)?;
            emu.push(Value::I32(s.starts_with(&p) as i32));
        }
        Op::EndsWith => {
            let p = pop_str(emu)?;
            let s = pop_str(emu)?;
            emu.push(Value::I32(s.ends_with(&p) as i32));
        }
        Op::Contains => {
            let needle = pop_str(emu)?;
            let s = pop_str(emu)?;
            emu.push(Value::I32(s.contains(&needle) as i32));
        }
        Op::Trim => {
            let s = pop_str(emu)?;
            emu.push(Value::Str(s.trim().to_owned()));
        }
        Op::ToUpper => {
            let s = pop_str(emu)?;
            emu.push(Value::Str(s.to_uppercase()));
        }
        Op::ToLower => {
            let s = pop_str(emu)?;
            emu.push(Value::Str(s.to_lowercase()));
        }
        Op::Replace => {
            let to = pop_str(emu)?;
            let from = pop_str(emu)?;
            let s = pop_str(emu)?;
            emu.push(Value::Str(s.replace(&from, &to)));
        }
        // `string.Intern(s)` returns the same string: leave it on the stack.
        Op::Intern => {}
        Op::ToCharArray => {
            // ToCharArray() or ToCharArray(start, len); UTF-16 code units as a char[].
            let range = if member_param_count(insn) >= 2 {
                let len = emu.pop().as_i32()?;
                let start = emu.pop().as_i32()?;
                Some((start, len))
            } else {
                None
            };
            let units: Vec<Value> = pop_str(emu)?
                .encode_utf16()
                .map(|u| Value::I32(u as i32))
                .collect();
            let slice = match range {
                Some((s, l)) => {
                    let s = usize::try_from(s).ok()?;
                    units.get(s..s + usize::try_from(l).ok()?)?.to_vec()
                }
                None => units,
            };
            emu.push(Value::array(
                Some(hao::dotnet::signature::TypeSig::CHAR),
                slice,
            ));
        }
        _ => unreachable!(),
    }
    Some(())
}

/// Whether `insn` constructs a `String` from a `char[]` (`new String(char[])` or
/// `new String(char[], int, int)`). The overloads collapse by name, so both are
/// matched and the argument count decides.
pub(crate) fn is_string_ctor(insn: &Instruction) -> bool {
    use StringMethod as S;
    matches!(
        &insn.operand,
        Operand::Token(t) if matches!(
            t.well_known_method(),
            Some(WellKnownMethod::String(S::NewChars | S::NewCharsRange))
        )
    )
}

/// Handles `newobj String(char[])` / `(char[], int, int)`: builds the string from
/// the array's UTF-16 code units (slicing for the range form). Pushes the string.
pub(crate) fn newobj_string(insn: &Instruction, emu: &mut Emulator) -> Option<()> {
    let (start, len) = if member_param_count(insn) >= 3 {
        let len = emu.pop().as_i32()?;
        let start = emu.pop().as_i32()?;
        (Some(start), Some(len))
    } else {
        (None, None)
    };
    let array = match emu.pop() {
        Value::Array(a) => a,
        _ => return None,
    };
    let units: Vec<u16> = array
        .borrow()
        .iter()
        .map(|v| v.as_i32().unwrap_or(0) as u16)
        .collect();
    let slice = match (start, len) {
        (Some(s), Some(l)) => {
            let s = usize::try_from(s).ok()?;
            units.get(s..s + usize::try_from(l).ok()?)?
        }
        _ => &units,
    };
    emu.push(Value::Str(String::from_utf16_lossy(slice)));
    Some(())
}
