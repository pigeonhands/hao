//! The modeled `System.Text.StringBuilder`.
//!
//! Indices and lengths count UTF-16 code units, as .NET's do; an edit that
//! would split a surrogate pair bails. Overloads share a catalog variant, so
//! each call's parameter types pick the shape, and a shape not handled (a
//! span, a pointer, a `decimal`) bails.

use hao::dotnet::il::MemberToken;
use hao::dotnet::signature::TypeSig;
use hao::prelude::well_known::StringBuilderMethod;

use crate::emul::Emulator;
use crate::intrinsics::{DefaultIntrinsics, Intrinsic};
use crate::value::{Native, NativeObject, ObjectVirtual, Value, VirtualDispatch};

use super::super::render::render;
use super::super::system::pop_format_call;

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
            ObjectVirtual::ToString => Some(Value::Str(self.text.clone().into())),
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

/// A `StringBuilder` instance method, on a builder made by
/// [`newobj_stringbuilder`].
pub(super) fn call(
    m: StringBuilderMethod,
    emu: &mut Emulator,
    callee: &MemberToken,
    intrinsics: &DefaultIntrinsics,
) -> Option<Intrinsic> {
    use StringBuilderMethod as S;
    // The constructors run through `newobj`; a `base(...)` call's receiver isn't
    // a modeled builder, so answer it before the receiver is taken.
    if matches!(
        m,
        S::New
            | S::NewStr
            | S::NewCapacity
            | S::NewCapacityMax
            | S::NewStrCapacity
            | S::NewSubstring
    ) {
        return Some(Intrinsic::Unhandled);
    }
    let params = callee.method_sig()?.params;
    // `Append(ref handler)`/`AppendLine(ref handler)` end an interpolated
    // string the handler already wrote into this builder.
    let interpolated = matches!(params.as_slice(), [TypeSig::ByRef(_)]);
    let (args, builder) = if is_append_format(m) {
        let text = pop_format_call(emu, callee)?;
        (vec![Value::Str(text.into())], emu.pop().into_native()?)
    } else {
        let args = emu.pop_many(params.len());
        (args, emu.pop().into_native()?)
    };
    // `Append(char, repeatCount)`: refuse an outsized run before building it.
    if m == S::AppendCharRepeat {
        emu.can_allocate(index(args.get(1)?)?)?;
    }
    let result = match m {
        S::AppendStr
        | S::AppendChar
        | S::AppendI32
        | S::AppendObj
        | S::AppendBool
        | S::AppendI64
        | S::AppendChars
        | S::AppendCharRepeat
        | S::AppendSubstring
        | S::AppendLineStr
        | S::AppendLine
        | S::AppendI8
        | S::AppendU8
        | S::AppendI16
        | S::AppendU16
        | S::AppendU32
        | S::AppendU64
        | S::AppendF32
        | S::AppendF64
        | S::AppendBuilder
        | S::AppendCharsRange
        | S::AppendInterpolated
        | S::AppendLineInterpolated
        | S::AppendFormat
        | S::AppendFormat2
        | S::AppendFormat3
        | S::AppendFormatObjects
        | S::AppendFormatProvider
        | S::AppendFormatProvider2
        | S::AppendFormatProvider3
        | S::AppendFormatProviderObjects => {
            let mut text = match m {
                _ if interpolated => String::new(),
                _ if is_append_format(m) => args[0].as_str()?.to_owned(),
                S::AppendLineStr | S::AppendLine if params.is_empty() => String::new(),
                _ => value_text(&params, &args)?,
            };
            if matches!(
                m,
                S::AppendLineStr | S::AppendLine | S::AppendLineInterpolated
            ) {
                text.push_str(&intrinsics.env.new_line());
            }
            emu.allocate(text.len())?;
            builder.with_mut::<StringBuilder, _>(|b| b.text.push_str(&text))?;
            Some(Value::Native(builder))
        }
        S::InsertStr
        | S::InsertChar
        | S::InsertBool
        | S::InsertI8
        | S::InsertU8
        | S::InsertI16
        | S::InsertU16
        | S::InsertI32
        | S::InsertU32
        | S::InsertI64
        | S::InsertU64
        | S::InsertF32
        | S::InsertF64
        | S::InsertObj
        | S::InsertChars => {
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
        S::Remove => {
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
        S::Replace | S::ReplaceChar => {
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
                    Value::Str(s) => s.to_string(),
                    Value::Null => String::new(),
                    _ => return None,
                };
                builder.with_mut::<StringBuilder, _>(|b| b.text = b.text.replace(&from, &to))?;
            } else {
                return None;
            }
            Some(Value::Native(builder))
        }
        S::GetLength => {
            let len = builder.with::<StringBuilder, _>(|b| units(&b.text).len())?;
            Some(Value::I32(len as i32))
        }
        S::SetLength => {
            let len = index(args.first()?)?;
            emu.can_allocate(len)?;
            // Growing pads with NUL characters.
            edit_units(&builder, |text| {
                text.resize(len, 0);
                Some(())
            })?;
            None
        }
        S::GetChars => {
            let at = index(args.first()?)?;
            let unit = builder.with::<StringBuilder, _>(|b| units(&b.text).get(at).copied())??;
            Some(Value::I32(unit.into()))
        }
        S::SetChars => {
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
        S::Clear => {
            builder.with_mut::<StringBuilder, _>(|b| b.text.clear())?;
            Some(Value::Native(builder))
        }
        S::ToString | S::ToStringRange => {
            let text = builder.with::<StringBuilder, _>(|b| b.text.clone())?;
            match args.as_slice() {
                [] => Some(Value::Str(text.into())),
                [start, count] => {
                    let text = units(&text);
                    let start = index(start)?;
                    let range = start..start.checked_add(index(count)?)?;
                    Some(Value::Str(string_of(text.get(range)?)?.into()))
                }
                _ => return None,
            }
        }
        _ => return Some(Intrinsic::Unhandled),
    };
    if let Some(value) = result {
        emu.push(value);
    }
    Some(Intrinsic::Applied)
}

/// Whether `m` is an `AppendFormat` overload (an optional `IFormatProvider`, the
/// format string, then its arguments).
fn is_append_format(m: StringBuilderMethod) -> bool {
    use StringBuilderMethod as S;
    matches!(
        m,
        S::AppendFormat
            | S::AppendFormat2
            | S::AppendFormat3
            | S::AppendFormatObjects
            | S::AppendFormatProvider
            | S::AppendFormatProvider2
            | S::AppendFormatProvider3
            | S::AppendFormatProviderObjects
    )
}

/// Handles `newobj StringBuilder(..)`: no arguments or capacities give an empty
/// builder; `(string[, capacity])` seeds the text; `(string, start, length,
/// capacity)` seeds a substring. Pushes the new builder.
pub(crate) fn newobj_stringbuilder(callee: &MemberToken, emu: &mut Emulator) -> Option<()> {
    let params = callee.method_sig()?.params;
    let args = emu.pop_many(params.len());
    let int = TypeSig::INT32;
    let seed = |value: &Value| match value {
        Value::Str(s) => Some(s.to_string()),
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
