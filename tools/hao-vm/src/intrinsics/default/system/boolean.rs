//! `Boolean.ToString`, `Parse` and `TryParse`.

use hao::prelude::well_known::BooleanMethod;

use crate::emul::Emulator;
use crate::value::Value;

use super::super::{pop_deref, write_ref};

pub(super) fn call(m: BooleanMethod, emu: &mut Emulator) -> Option<()> {
    match m {
        // Instance `ToString` receives the value's address.
        BooleanMethod::ToString => {
            let value = pop_deref(emu).as_i64()?;
            emu.push(Value::Str(if value != 0 { "True" } else { "False" }.into()));
        }
        // A string that isn't a boolean, or null, throws.
        BooleanMethod::Parse => {
            let parsed = parse_boolean(&emu.pop().as_str()?.to_string()?)??;
            emu.push(Value::I32(parsed as i32));
        }
        BooleanMethod::TryParse => {
            let out = emu.pop();
            let parsed = match emu.pop() {
                Value::Str(text) => parse_boolean(&text.to_string()?)?,
                Value::Null => None,
                _ => return None,
            };
            write_ref(emu, &out, Value::I32(parsed.unwrap_or(false) as i32))?;
            emu.push(Value::I32(parsed.is_some() as i32));
        }
    }
    Some(())
}

/// `Boolean.TryParse(text)`: "True"/"False" in any case, with white space and
/// NULs around it; `Some(None)` for any other text. `None` for non-ASCII text,
/// which could case-fold onto those letters.
pub(crate) fn parse_boolean(text: &str) -> Option<Option<bool>> {
    let trimmed = text.trim_matches(|c: char| c.is_whitespace() || c == '\0');
    if !trimmed.is_ascii() {
        return None;
    }
    Some(match trimmed.to_ascii_lowercase().as_str() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    })
}
