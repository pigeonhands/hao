//! Text of a value as .NET's `ToString` renders it.
//!
//! On the stack a `bool`, `char`, `int` and `uint` are all an `I32`, so the
//! text depends on the type the value was declared with: a parameter's or a
//! generic argument's. Through `object` a value carries its own type: a
//! string, a modeled object, or a box, which remembers the type it was boxed
//! as.

use hao::dotnet::signature::{PrimitiveType, TypeSig};

use hao::dotnet::entries::{Entry, TypeDef};

use crate::value::{BoxedType, ObjectVirtual, Value};

/// `value` as a value of static type `ty` renders. `None` where the text
/// isn't known.
pub(super) fn render(value: &Value, ty: &TypeSig) -> Option<String> {
    use PrimitiveType as P;
    let TypeSig::Primitive(primitive) = ty else {
        return render_object(value);
    };
    Some(match primitive {
        P::String | P::Object => return render_object(value),
        P::Char => String::from_utf16(&[u16::try_from(value.as_i32()?).ok()?]).ok()?,
        P::Boolean => if value.as_i32()? != 0 {
            "True"
        } else {
            "False"
        }
        .to_owned(),
        P::I1 | P::I2 | P::I4 => value.as_i32()?.to_string(),
        P::U1 => (value.as_i32()? as u8).to_string(),
        P::U2 => (value.as_i32()? as u16).to_string(),
        P::U4 => (value.as_i32()? as u32).to_string(),
        P::I8 => value.as_i64()?.to_string(),
        P::U8 => (value.as_i64()? as u64).to_string(),
        P::R4 | P::R8 => match value {
            Value::F64(v, _) => render_float(*v, *primitive == P::R4)?,
            _ => return None,
        },
        _ => return None,
    })
}

/// `value` reached through `object`: a string, `null` (rendered empty, as
/// concatenation and formatting do) or a modeled object's own `ToString`.
pub(super) fn render_object(value: &Value) -> Option<String> {
    match value {
        Value::Str(s) => Some(s.clone()),
        Value::Null => Some(String::new()),
        Value::Boxed(b) if matches!(b.value, Value::Object(_)) => render_object(&b.value),
        Value::Boxed(b) if matches!(b.value, Value::Bcl(_)) => render_object(&b.value),
        Value::Bcl(value) => super::system::render_value_struct(value),
        Value::Type(ty) => ty.to_text(),
        Value::Boxed(b) => match &b.ty {
            BoxedType::Primitive(p) => render(&b.value, &TypeSig::Primitive(*p)),
            BoxedType::ValueType(ty) => crate::enums::to_string(ty, &b.value),
        },
        Value::Object(object) => default_to_string(&object.borrow().ty),
        Value::Native(n) => match n.object_virtual(ObjectVirtual::ToString, &[])? {
            Value::Str(s) => Some(s),
            _ => None,
        },
        _ => None,
    }
}

/// The text `Object.ToString()` gives an instance of the in-module `ty`: its
/// type's full name, `Ns.Outer+Inner`. `None` when the type or one of its
/// in-module bases declares its own `ToString()`, which would have to run,
/// and for a generic type, whose name includes its type arguments.
fn default_to_string(ty: &Entry<TypeDef>) -> Option<String> {
    let name = {
        let def = ty.get();
        if !def.generic_params.is_empty() {
            return None;
        }
        def.full_name().replace('/', "+")
    };
    let mut next = Some(ty.clone());
    while let Some(ty) = next {
        let def = ty.get();
        let overrides = def.methods.iter().any(|m| {
            let m = m.get();
            !m.is_static() && m.name == "ToString" && m.signature.params.is_empty()
        });
        if overrides {
            return None;
        }
        next = def
            .extends
            .as_ref()
            .and_then(|base| base.resolve_definition());
    }
    Some(name)
}

/// A `float`/`double` in its shortest round-trip form, while that is plain
/// positional notation in both .NET and Rust. .NET switches to exponent form
/// below 1E-04 and from 1E+15 (`double`) or 1E+07 (`float`).
fn render_float(v: f64, single: bool) -> Option<String> {
    let magnitude = v.abs();
    let limit = if single { 1e7 } else { 1e15 };
    if !v.is_finite() || (magnitude != 0.0 && !(1e-4..limit).contains(&magnitude)) {
        return None;
    }
    Some(if single {
        (v as f32).to_string()
    } else {
        v.to_string()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_declared_type_picks_the_text() {
        let one = Value::I32(1);
        assert_eq!(render(&one, &TypeSig::BOOL).as_deref(), Some("True"));
        assert_eq!(
            render(&Value::I32(65), &TypeSig::CHAR).as_deref(),
            Some("A")
        );
        let uint = TypeSig::Primitive(PrimitiveType::U4);
        assert_eq!(
            render(&Value::I32(-1), &uint).as_deref(),
            Some("4294967295")
        );
        // A scalar through `object` lost its type.
        assert_eq!(render(&one, &TypeSig::OBJECT), None);
        assert_eq!(render(&Value::Null, &TypeSig::OBJECT).as_deref(), Some(""));
    }

    #[test]
    fn floats_render_only_in_positional_range() {
        let double = TypeSig::FLOAT64;
        let r = |v: f64| render(&Value::F64(v, crate::value::FloatWidth::R8), &double);
        assert_eq!(r(0.1 + 0.2).as_deref(), Some("0.30000000000000004"));
        assert_eq!(r(-0.0).as_deref(), Some("-0"));
        assert_eq!(r(1e15), None);
        assert_eq!(r(1e-5), None);
        assert_eq!(r(f64::NAN), None);
    }
}
