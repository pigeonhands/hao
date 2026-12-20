//! An in-module type's overrides of `Object.Equals`, `GetHashCode` and
//! `ToString`, seen from a modeled BCL method: a dictionary keyed by such a
//! type asks the key's own `GetHashCode` and `Equals`, and `String.Concat`
//! asks its `ToString`, each called back through the interpreter as .NET
//! calls them.

use hao::dotnet::entries::{Entry, TypeDef, TypeDefOrRef};
use hao::dotnet::signature::TypeSig;
use hao::prelude::well_known::{ObjectMethod, SystemType, WellKnownMethod};

use super::callback::{known, Stop};
use super::collections::identity_equality;
use crate::intrinsics::{IntrinsicCall, Invoked};
use crate::value::Value;

/// Whether `ty`, or an in-module base of it, declares that it implements
/// `interface` (generic or not).
pub(super) fn implements(ty: &Entry<TypeDef>, interface: SystemType) -> bool {
    let named = |implemented: &TypeDefOrRef| match implemented {
        TypeDefOrRef::TypeSpec(spec) => match &spec.get().signature {
            TypeSig::GenericInst { generic, .. } => match &**generic {
                TypeSig::Class(definition) | TypeSig::ValueType(definition) => {
                    definition.full_name_is(interface)
                }
                _ => false,
            },
            _ => false,
        },
        other => other.full_name_is(interface),
    };
    let mut current = Some(ty.clone());
    while let Some(t) = current {
        let td = t.get();
        if td.interfaces.iter().any(|i| named(&i.interface)) {
            return true;
        }
        current = match &td.extends {
            Some(TypeDefOrRef::TypeDef(base)) => Some(base.clone()),
            _ => None,
        };
    }
    false
}

/// The in-module class of `value` when it overrides `Equals(object)`: its
/// equality is whatever that override answers.
fn equality_override(value: &Value) -> Option<Entry<TypeDef>> {
    let Value::Object(object) = value else {
        return None;
    };
    let ty = object.borrow().ty.clone();
    (!ty.get().is_value_type() && !identity_equality(&ty)).then_some(ty)
}

/// Whether `value` is an object whose class overrides `Equals(object)`.
pub(super) fn overrides_equals(value: &Value) -> bool {
    equality_override(value).is_some()
}

fn method(method: ObjectMethod) -> WellKnownMethod {
    WellKnownMethod::Object(method)
}

/// `EqualityComparer<T>.Default.Equals(stored, probe)` where `probe` is an
/// object whose class overrides `Equals`: the stored element's `Equals` is
/// the one called, with `probe` as its argument.
pub(super) fn equals_with(
    stored: &Value,
    probe: &Value,
    call: &mut IntrinsicCall<'_>,
) -> Result<bool, Stop> {
    match stored {
        Value::Null => return Ok(false),
        Value::Unknown => return Err(Stop::Unevaluable),
        _ => {}
    }
    let Some(ty) = equality_override(stored) else {
        // A default equality (identity, or a string's or number's own) never
        // equals an instance of a class with its own `Equals`.
        return Ok(false);
    };
    // The default comparer of a `T : IEquatable<T>` calls `Equals(T)`, which
    // may differ from `Equals(object)`.
    if implements(&ty, SystemType::IEquatable_1) {
        return Err(Stop::Unevaluable);
    }
    match call.call_override(
        stored,
        method(ObjectMethod::EqualsObj),
        std::slice::from_ref(probe),
    ) {
        Invoked::Value(answer) => Ok(known(answer.as_i32())? != 0),
        Invoked::Threw(thrown) => Err(Stop::Threw(thrown)),
        Invoked::Void | Invoked::NoOverride | Invoked::Unevaluable => Err(Stop::Unevaluable),
    }
}

/// `probe.GetHashCode()` for an object whose class overrides `Equals`. Its
/// class must override `GetHashCode` too: the default one is an identity
/// hash, which can't be known.
pub(super) fn hash_with(probe: &Value, call: &mut IntrinsicCall<'_>) -> Result<i32, Stop> {
    match call.call_override(probe, method(ObjectMethod::GetHashCode), &[]) {
        Invoked::Value(hash) => known(hash.as_i32()),
        Invoked::Threw(thrown) => Err(Stop::Threw(thrown)),
        Invoked::Void | Invoked::NoOverride | Invoked::Unevaluable => Err(Stop::Unevaluable),
    }
}

/// How `value` renders through `object`, when that runs code of the module:
/// the text (or `null`) its class's `ToString` override returns. `None` when
/// it isn't such an object, so it renders as it would without overrides.
/// With `formatting`, a class that implements `IFormattable`,
/// `ISpanFormattable` or `IConvertible` stops the run: .NET's formatting calls
/// those instead of `ToString()`.
pub(super) fn to_string(
    value: &Value,
    formatting: bool,
    call: &mut IntrinsicCall<'_>,
) -> Result<Option<Value>, Stop> {
    let object = match value {
        // A struct passed by value (`AppendFormatted<TStruct>`): left to the
        // call, which renders only what it knows.
        Value::Object(object) if object.borrow().ty.get().is_value_type() => return Ok(None),
        Value::Object(object) => object.clone(),
        Value::Boxed(boxed) => match &boxed.value {
            Value::Object(object) => object.clone(),
            _ => return Ok(None),
        },
        _ => return Ok(None),
    };
    let ty = object.borrow().ty.clone();
    let formatted_otherwise = [
        SystemType::IFormattable,
        SystemType::ISpanFormattable,
        SystemType::IConvertible,
    ]
    .into_iter()
    .any(|interface| implements(&ty, interface));
    if formatting && formatted_otherwise {
        return Err(Stop::Unevaluable);
    }
    match call.call_override(value, method(ObjectMethod::ToString), &[]) {
        Invoked::Value(text @ (Value::Str(_) | Value::Null)) => Ok(Some(text)),
        Invoked::NoOverride => Ok(None),
        Invoked::Threw(thrown) => Err(Stop::Threw(thrown)),
        Invoked::Value(_) | Invoked::Void | Invoked::Unevaluable => Err(Stop::Unevaluable),
    }
}

/// Which arguments a rendering call turns into text, in the order .NET calls
/// their `ToString`.
enum Rendered {
    /// These arguments, `object` or `T`, left to right.
    Arguments { formatting: bool },
    /// The elements of the `object[]` argument at this index, in order.
    Elements { array: usize },
    /// The arguments a composite format string at this index names, in the
    /// order its placeholders name them; after it, `object`s or an
    /// `object[]`.
    Placeholders { format: usize },
}

fn rendered(method: WellKnownMethod) -> Option<Rendered> {
    use hao::prelude::well_known::{
        AppendInterpolatedStringHandlerMethod as Append, ConvertMethod,
        DefaultInterpolatedStringHandlerMethod as Interpolated, StringBuilderMethod, StringMethod,
    };
    use WellKnownMethod as W;
    Some(match method {
        W::String(
            StringMethod::ConcatObj | StringMethod::ConcatObj2 | StringMethod::ConcatObj3,
        )
        | W::StringBuilder(StringBuilderMethod::AppendObj) => {
            Rendered::Arguments { formatting: false }
        }
        W::Convert(ConvertMethod::ToStringObj)
        | W::DefaultInterpolatedStringHandler(
            Interpolated::AppendFormatted
            | Interpolated::AppendFormattedT
            | Interpolated::AppendFormattedStr,
        )
        | W::AppendInterpolatedStringHandler(
            Append::AppendFormatted | Append::AppendFormattedT | Append::AppendFormattedStr,
        ) => Rendered::Arguments { formatting: true },
        W::String(StringMethod::ConcatObjects) => Rendered::Elements { array: 0 },
        W::String(StringMethod::JoinObjects) => Rendered::Elements { array: 1 },
        W::String(
            StringMethod::FormatObj
            | StringMethod::FormatObj2
            | StringMethod::FormatObj3
            | StringMethod::FormatObjects,
        )
        | W::StringBuilder(
            StringBuilderMethod::AppendFormat
            | StringBuilderMethod::AppendFormat2
            | StringBuilderMethod::AppendFormatObjects
            | StringBuilderMethod::AppendFormat3,
        ) => Rendered::Placeholders { format: 0 },
        W::String(
            StringMethod::FormatProviderObjects
            | StringMethod::FormatProviderObj
            | StringMethod::FormatProviderObj2
            | StringMethod::FormatProviderObj3,
        )
        | W::StringBuilder(
            StringBuilderMethod::AppendFormatProvider
            | StringBuilderMethod::AppendFormatProvider2
            | StringBuilderMethod::AppendFormatProvider3
            | StringBuilderMethod::AppendFormatProviderObjects,
        ) => Rendered::Placeholders { format: 1 },
        _ => return None,
    })
}

/// Before a call that renders `object` arguments as text (`String.Concat`,
/// `Join`, `Format`, `StringBuilder.Append(object)`, interpolation): each
/// argument that is an object whose class overrides `ToString` is replaced,
/// on the stack, by the text the override returns. The calls run in the
/// order .NET makes them, and an `object[]` argument is replaced by a copy.
/// `Some` answer when an override threw or can't be run; the arguments are
/// popped.
pub(super) fn render_arguments(
    method: WellKnownMethod,
    call: &mut IntrinsicCall<'_>,
) -> Option<crate::intrinsics::Intrinsic> {
    let rendered = rendered(method)?;
    let params = super::member_param_count(call.token);
    let base = call.emu.stack.len().checked_sub(params)?;
    match substitute(&rendered, base, params, call) {
        Ok(()) => None,
        Err(stop) => {
            call.emu.pop_many(params);
            Some(stop.into())
        }
    }
}

fn substitute(
    rendered: &Rendered,
    base: usize,
    params: usize,
    call: &mut IntrinsicCall<'_>,
) -> Result<(), Stop> {
    match *rendered {
        Rendered::Arguments { formatting } => {
            for slot in base..base + params {
                let value = call.emu.stack[slot].clone();
                if let Some(text) = to_string(&value, formatting, call)? {
                    call.emu.stack[slot] = text;
                }
            }
        }
        Rendered::Elements { array } => {
            let Some(Value::Array(items)) = call.emu.stack.get(base + array).cloned() else {
                return Ok(());
            };
            let mut elements = items.borrow().items.clone();
            let mut changed = false;
            for element in &mut elements {
                if let Some(text) = to_string(element, false, call)? {
                    *element = text;
                    changed = true;
                }
            }
            if changed {
                call.emu.stack[base + array] = Value::array(Some(TypeSig::OBJECT), elements);
            }
        }
        Rendered::Placeholders { format } => {
            let Some(Value::Str(text)) = call.emu.stack.get(base + format).cloned() else {
                return Ok(());
            };
            let first = base + format + 1;
            let from_array =
                params == format + 2 && matches!(call.emu.stack.get(first), Some(Value::Array(_)));
            let mut values = match (from_array, call.emu.stack.get(first)) {
                (true, Some(Value::Array(items))) => items.borrow().items.clone(),
                _ => call.emu.stack[first..base + params].to_vec(),
            };
            let mut texts: Vec<Option<Value>> = vec![None; values.len()];
            for index in placeholder_indices(&text) {
                let Some(value) = values.get(index) else {
                    // .NET throws `FormatException`; the format call does too.
                    break;
                };
                if let Some(rendered) = to_string(value, true, call)? {
                    // A placeholder named twice calls `ToString` twice; the
                    // text must be the same both times to stand for both.
                    match &texts[index] {
                        Some(earlier) if *earlier != rendered => return Err(Stop::Unevaluable),
                        _ => texts[index] = Some(rendered),
                    }
                }
            }
            if texts.iter().all(Option::is_none) {
                return Ok(());
            }
            for (value, text) in values.iter_mut().zip(texts) {
                if let Some(text) = text {
                    *value = text;
                }
            }
            if from_array {
                call.emu.stack[first] = Value::array(Some(TypeSig::OBJECT), values);
            } else {
                call.emu.stack.splice(first..base + params, values);
            }
        }
    }
    Ok(())
}

/// The argument indices a composite format string's placeholders name, in
/// order; it stops at the first malformed placeholder, where .NET throws.
fn placeholder_indices(format: &str) -> Vec<usize> {
    let mut indices = Vec::new();
    let mut chars = format.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '{' if chars.peek() == Some(&'{') => {
                chars.next();
            }
            '{' => {
                let mut index = String::new();
                while let Some(digit) = chars.next_if(char::is_ascii_digit) {
                    index.push(digit);
                }
                let Ok(index) = index.parse() else {
                    break;
                };
                indices.push(index);
                // The alignment and format spec up to the closing brace.
                if !chars.by_ref().any(|c| c == '}') {
                    break;
                }
            }
            _ => {}
        }
    }
    indices
}

#[cfg(test)]
mod tests {
    use super::placeholder_indices;

    #[test]
    fn placeholders_in_the_order_they_appear() {
        assert_eq!(placeholder_indices("{1} and {0,5:X} {{2}} {1}"), [1, 0, 1]);
        assert_eq!(placeholder_indices("{x}"), Vec::<usize>::new());
    }
}
