//! Text of a value as .NET's `ToString` renders it.
//!
//! On the stack a `bool`, `char`, `int` and `uint` are all an `I32`, so the
//! text depends on the type the value was declared with: a parameter's or a
//! generic argument's. Through `object` a value carries its own type: a
//! string, a modeled object, or a box, which remembers the type it was boxed
//! as.

use hao::dotnet::signature::{PrimitiveType, TypeSig};

use hao::dotnet::entries::{Entry, TypeDef};

use crate::value::{BoxedType, FloatWidth, ObjectVirtual, Value, VmString};

/// `value` as a value of static type `ty` renders. `None` where the text
/// isn't known.
pub(super) fn render(value: &Value, ty: &TypeSig) -> Option<VmString> {
    use PrimitiveType as P;
    let TypeSig::Primitive(primitive) = ty else {
        return render_object(value);
    };
    let text = match primitive {
        P::String | P::Object => return render_object(value),
        P::Char => return Some(VmString::from_units([u16::try_from(value.as_i32()?).ok()?])),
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
    };
    Some(text.into())
}

/// `value` reached through `object`: a string, `null` (rendered empty, as
/// concatenation and formatting do) or a modeled object's own `ToString`.
pub(super) fn render_object(value: &Value) -> Option<VmString> {
    let text = match value {
        Value::Str(s) => return Some(s.clone()),
        Value::Null => return Some(VmString::default()),
        Value::Boxed(b) if matches!(b.value, Value::Object(_)) => return render_object(&b.value),
        Value::Boxed(b) if matches!(b.value, Value::Bcl(_)) => return render_object(&b.value),
        Value::Bcl(value) => super::system::render_value_struct(value),
        Value::Type(ty) => ty.to_text(),
        Value::Boxed(b) => match &b.ty {
            BoxedType::Primitive(p) => return render(&b.value, &TypeSig::Primitive(*p)),
            BoxedType::ValueType(ty) => crate::enums::to_string(ty, &b.value),
        },
        Value::Object(object) => default_to_string(&object.borrow().ty),
        Value::Native(n) => match n.object_virtual(ObjectVirtual::ToString, &[])? {
            Value::Str(s) => return Some(s),
            _ => None,
        },
        _ => None,
    };
    text.map(VmString::from)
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

/// A `float`/`double` as `ToString()` writes it, where that text is known (see
/// [`format_float`](super::system::format_float)).
fn render_float(v: f64, single: bool) -> Option<String> {
    let width = if single {
        FloatWidth::R4
    } else {
        FloatWidth::R8
    };
    super::system::format_float(width, v, "")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_declared_type_picks_the_text() {
        let one = Value::I32(1);
        assert_eq!(render(&one, &TypeSig::BOOL), Some("True".into()));
        assert_eq!(render(&Value::I32(65), &TypeSig::CHAR), Some("A".into()));
        let uint = TypeSig::Primitive(PrimitiveType::U4);
        assert_eq!(render(&Value::I32(-1), &uint), Some("4294967295".into()));
        // A scalar through `object` lost its type.
        assert_eq!(render(&one, &TypeSig::OBJECT), None);
        assert_eq!(render(&Value::Null, &TypeSig::OBJECT), Some("".into()));
    }

    #[test]
    fn floats_render_where_dotnet_writes_no_exponent() {
        let double = TypeSig::FLOAT64;
        let r = |v: f64| render(&Value::F64(v, crate::value::FloatWidth::R8), &double);
        assert_eq!(r(0.1 + 0.2), Some("0.30000000000000004".into()));
        assert_eq!(r(-0.0), Some("-0".into()));
        assert_eq!(r(1e16), Some("10000000000000000".into()));
        assert_eq!(r(f64::NAN), Some("NaN".into()));
        // .NET writes these with an exponent.
        assert_eq!(r(1e17), None);
        assert_eq!(r(1e-5), None);
    }
}
