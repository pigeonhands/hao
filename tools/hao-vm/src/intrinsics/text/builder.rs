//! The modeled `System.Text.StringBuilder`.
//!
//! Indices and lengths count UTF-16 code units, as .NET's do; an edit that
//! would split a surrogate pair bails. Overloads share a catalog variant, so
//! each call's parameter types pick the shape, and a shape not handled (a
//! span, a pointer, a `decimal`) bails.

use hao::dotnet::il::{Instruction, Operand};
use hao::dotnet::signature::TypeSig;
use hao::prelude::well_known::{StringBuilderMethod, WellKnownMethod};

use crate::emul::Emulator;
use crate::value::{Native, NativeObject, ObjectVirtual, Value, VirtualDispatch};

use super::super::callee_sig;
use super::super::render::render;
use super::super::system::pop_format_call;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Op {
    Append,
    AppendLine,
    AppendFormat,
    Insert,
    Remove,
    Replace,
    Length,
    SetLength,
    Chars,
    SetChars,
    Clear,
    ToString,
}

pub(super) fn recognize(m: StringBuilderMethod) -> Option<Op> {
    use StringBuilderMethod as S;
    Some(match m {
        S::AppendStr
        | S::AppendChar
        | S::AppendI32
        | S::AppendObj
        | S::AppendBool
        | S::AppendI64
        | S::AppendChars
        | S::AppendCharRepeat
        | S::AppendSubstring => Op::Append,
        S::AppendLineStr | S::AppendLine => Op::AppendLine,
        S::AppendFormat | S::AppendFormat2 | S::AppendFormatObjects => Op::AppendFormat,
        S::InsertStr | S::InsertChar => Op::Insert,
        S::Remove => Op::Remove,
        S::Replace | S::ReplaceChar => Op::Replace,
        S::GetLength => Op::Length,
        S::SetLength => Op::SetLength,
        S::GetChars => Op::Chars,
        S::SetChars => Op::SetChars,
        S::Clear => Op::Clear,
        S::ToString | S::ToStringRange => Op::ToString,
        // The `.ctor`s are handled on the `newobj` path.
        S::New | S::NewStr => return None,
    })
}

/// A modeled [`System.Text.StringBuilder`], holding its accumulated text.
#[derive(Debug, Default)]
pub struct StringBuilder {
    /// The text built so far.
    pub text: String,
}

impl NativeObject for StringBuilder {
    fn type_name(&self) -> &'static str {
        "StringBuilder"
    }

    fn as_object_virtual(&self) -> Option<&dyn VirtualDispatch<ObjectVirtual>> {
        Some(self)
    }
}

impl VirtualDispatch<ObjectVirtual> for StringBuilder {
    fn dispatch(&self, method: ObjectVirtual, _args: &[Value]) -> Option<Value> {
        match method {
            ObjectVirtual::ToString => Some(Value::Str(self.text.clone())),
        }
    }
}

fn units(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

fn string_of(units: &[u16]) -> Option<String> {
    String::from_utf16(units).ok()
}

fn index(value: &Value) -> Option<usize> {
    usize::try_from(value.as_i32()?).ok()
}

fn code_unit(value: &Value) -> Option<u16> {
    u16::try_from(value.as_i32()?).ok()
}

fn pop_args(emu: &mut Emulator, count: usize) -> Vec<Value> {
    let mut args: Vec<Value> = (0..count).map(|_| emu.pop()).collect();
    args.reverse();
    args
}

/// Runs `edit` on the builder's text as code units and stores the result.
fn edit_units(builder: &Native, edit: impl FnOnce(&mut Vec<u16>) -> Option<()>) -> Option<()> {
    builder.with_mut::<StringBuilder, _>(|b| {
        let mut text = units(&b.text);
        edit(&mut text)?;
        b.text = string_of(&text)?;
        Some(())
    })?
}

/// The text one `Append`/`Insert` value contributes, by its parameter shape.
fn value_text(params: &[TypeSig], args: &[Value]) -> Option<String> {
    let char_array = TypeSig::sz_array(TypeSig::CHAR);
    let chars = |value: &Value| -> Option<Vec<u16>> {
        match value {
            Value::Null => Some(Vec::new()),
            Value::Array(items) => items.borrow().iter().map(code_unit).collect(),
            _ => None,
        }
    };
    match (params, args) {
        ([ty], [value]) if *ty == char_array => string_of(&chars(value)?),
        ([ty], [value]) => render(value, ty),
        ([c, n], [value, count]) if *c == TypeSig::CHAR && *n == TypeSig::INT32 => {
            string_of(&vec![code_unit(value)?; index(count)?])
        }
        ([ty, s, n], [value, start, count]) if *s == TypeSig::INT32 && *n == TypeSig::INT32 => {
            let source = if *ty == TypeSig::STRING {
                units(value.as_str()?)
            } else if *ty == char_array {
                chars(value)?
            } else {
                return None;
            };
            let start = index(start)?;
            string_of(source.get(start..start.checked_add(index(count)?)?)?)
        }
        _ => None,
    }
}

pub(super) fn apply(
    op: Op,
    emu: &mut Emulator,
    insn: &Instruction,
    env: &dyn crate::interp::EnvProvider,
) -> Option<()> {
    let params = callee_sig(insn)?.params;
    // `Append(ref handler)`/`AppendLine(ref handler)` end an interpolated
    // string the handler already wrote into this builder.
    let interpolated = matches!(params.as_slice(), [TypeSig::ByRef(_)]);
    let (args, builder) = if op == Op::AppendFormat {
        let text = pop_format_call(emu, insn)?;
        (vec![Value::Str(text)], emu.pop().as_native()?)
    } else {
        let args = pop_args(emu, params.len());
        (args, emu.pop().as_native()?)
    };
    let result = match op {
        Op::Append | Op::AppendLine | Op::AppendFormat => {
            let mut text = match op {
                _ if interpolated => String::new(),
                Op::AppendFormat => args[0].as_str()?.to_owned(),
                Op::AppendLine if params.is_empty() => String::new(),
                _ => value_text(&params, &args)?,
            };
            if op == Op::AppendLine {
                text.push_str(&env.new_line());
            }
            builder.with_mut::<StringBuilder, _>(|b| b.text.push_str(&text))?;
            Some(Value::Native(builder))
        }
        Op::Insert => {
            let [at, value_type] = params.as_slice() else {
                return None;
            };
            if *at != TypeSig::INT32 {
                return None;
            }
            let value = units(&value_text(std::slice::from_ref(value_type), &args[1..])?);
            let at = index(&args[0])?;
            edit_units(&builder, |text| {
                if at > text.len() {
                    return None;
                }
                text.splice(at..at, value);
                Some(())
            })?;
            Some(Value::Native(builder))
        }
        Op::Remove => {
            if params != [TypeSig::INT32, TypeSig::INT32] {
                return None;
            }
            let start = index(&args[0])?;
            let end = start.checked_add(index(&args[1])?)?;
            edit_units(&builder, |text| {
                text.get(start..end)?;
                text.drain(start..end);
                Some(())
            })?;
            Some(Value::Native(builder))
        }
        Op::Replace => {
            if params == [TypeSig::CHAR, TypeSig::CHAR] {
                let (from, to) = (code_unit(&args[0])?, code_unit(&args[1])?);
                edit_units(&builder, |text| {
                    text.iter_mut()
                        .filter(|u| **u == from)
                        .for_each(|u| *u = to);
                    Some(())
                })?;
            } else if params == [TypeSig::STRING, TypeSig::STRING] {
                // A null or empty old value throws; a null new value removes.
                let from = args[0].as_str().filter(|s| !s.is_empty())?.to_owned();
                let to = match &args[1] {
                    Value::Str(s) => s.clone(),
                    Value::Null => String::new(),
                    _ => return None,
                };
                builder.with_mut::<StringBuilder, _>(|b| b.text = b.text.replace(&from, &to))?;
            } else {
                return None;
            }
            Some(Value::Native(builder))
        }
        Op::Length => {
            let len = builder.with::<StringBuilder, _>(|b| units(&b.text).len())?;
            Some(Value::I32(len as i32))
        }
        Op::SetLength => {
            let len = index(args.first()?)?;
            // Growing pads with NUL characters.
            edit_units(&builder, |text| {
                text.resize(len, 0);
                Some(())
            })?;
            None
        }
        Op::Chars => {
            let at = index(args.first()?)?;
            let unit = builder.with::<StringBuilder, _>(|b| units(&b.text).get(at).copied())??;
            Some(Value::I32(unit.into()))
        }
        Op::SetChars => {
            let [at, unit] = args.as_slice() else {
                return None;
            };
            let (at, unit) = (index(at)?, code_unit(unit)?);
            edit_units(&builder, |text| {
                *text.get_mut(at)? = unit;
                Some(())
            })?;
            None
        }
        Op::Clear => {
            builder.with_mut::<StringBuilder, _>(|b| b.text.clear())?;
            Some(Value::Native(builder))
        }
        Op::ToString => {
            let text = builder.with::<StringBuilder, _>(|b| b.text.clone())?;
            match args.as_slice() {
                [] => Some(Value::Str(text)),
                [start, count] => {
                    let text = units(&text);
                    let start = index(start)?;
                    let range = start..start.checked_add(index(count)?)?;
                    Some(Value::Str(string_of(text.get(range)?)?))
                }
                _ => return None,
            }
        }
    };
    if let Some(value) = result {
        emu.push(value);
    }
    Some(())
}

/// Whether `insn` constructs a `StringBuilder`. The overloads collapse by
/// name, so every one matches and its parameters decide.
pub(crate) fn is_stringbuilder_ctor(insn: &Instruction) -> bool {
    use StringBuilderMethod as S;
    matches!(
        &insn.operand,
        Operand::Token(t) if matches!(
            t.well_known_method(),
            Some(WellKnownMethod::StringBuilder(S::New | S::NewStr))
        )
    )
}

/// Handles `newobj StringBuilder(..)`: no arguments or capacities give an empty
/// builder; `(string[, capacity])` seeds the text; `(string, start, length,
/// capacity)` seeds a substring. Pushes the new builder.
pub(crate) fn newobj_stringbuilder(insn: &Instruction, emu: &mut Emulator) -> Option<()> {
    let params = callee_sig(insn)?.params;
    let args = pop_args(emu, params.len());
    let int = TypeSig::INT32;
    let seed = |value: &Value| match value {
        Value::Str(s) => Some(s.clone()),
        Value::Null => Some(String::new()),
        _ => None,
    };
    let text = match (params.as_slice(), args.as_slice()) {
        ([], []) => String::new(),
        (p, _) if p.iter().all(|t| *t == int) && p.len() <= 2 => String::new(),
        ([s], [value]) if *s == TypeSig::STRING => seed(value)?,
        ([s, c], [value, _]) if *s == TypeSig::STRING && *c == int => seed(value)?,
        ([s, a, b, c], [value, start, len, _])
            if *s == TypeSig::STRING && [a, b, c].iter().all(|t| **t == int) =>
        {
            let text = units(value.as_str()?);
            let start = index(start)?;
            string_of(text.get(start..start.checked_add(index(len)?)?)?)?
        }
        _ => return None,
    };
    emu.push(Value::Native(Native::new(StringBuilder { text })));
    Some(())
}
