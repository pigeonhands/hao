//! In-module enums: their underlying type, and the text `Enum.ToString()`
//! gives a value of one.

use hao::dotnet::entries::{HasCustomAttributes, TypeDef, TypeDefOrRef};
use hao::dotnet::signature::{PrimitiveType, TypeSig};
use hao::prelude::well_known::SystemType;

use crate::value::Value;

/// The primitive underlying an in-module enum, read from its `value__` field.
pub(crate) fn underlying(ty: &TypeDefOrRef) -> Option<PrimitiveType> {
    let def = ty.resolve()?;
    let def = def.get();
    underlying_of(&def)
}

fn underlying_of(def: &TypeDef) -> Option<PrimitiveType> {
    if !def
        .extends
        .as_ref()
        .is_some_and(|base| base.is_system_type(SystemType::Enum))
    {
        return None;
    }
    def.fields.iter().find_map(|f| {
        let f = f.get();
        match (f.is_static(), &f.signature.ty) {
            (false, TypeSig::Primitive(p)) => Some(*p),
            _ => None,
        }
    })
}

/// The width in bits of an enum's underlying type, and whether it is signed.
fn layout(primitive: PrimitiveType) -> Option<(u32, bool)> {
    use PrimitiveType as P;
    Some(match primitive {
        P::I1 => (8, true),
        P::U1 | P::Boolean => (8, false),
        P::I2 => (16, true),
        P::U2 | P::Char => (16, false),
        P::I4 => (32, true),
        P::U4 => (32, false),
        P::I8 => (64, true),
        P::U8 => (64, false),
        // IL allows an enum over a native integer; its width isn't fixed.
        P::I | P::U => return None,
        // Never an enum's underlying type.
        P::Void | P::R4 | P::R8 | P::String | P::Object | P::TypedByRef => return None,
    })
}

/// `value`'s bits at `width`, so a `uint` constant and the `I32` it is on
/// the stack compare equal.
fn bits(value: i64, width: u32) -> u64 {
    match width {
        64 => value as u64,
        _ => value as u64 & ((1u64 << width) - 1),
    }
}

/// The text `Enum.ToString()` gives `value` of the in-module enum `ty`: the
/// name of the member with that value or, for a `[Flags]` enum, the names
/// of the members that make it up, joined with `", "`. A value no member
/// accounts for is its number. `None` for a type that isn't an in-module
/// enum, and where two members share a value, since which name the runtime
/// picks then is unspecified.
pub(crate) fn to_string(ty: &TypeDefOrRef, value: &Value) -> Option<String> {
    let def = ty.resolve()?;
    let def = def.get();
    let (width, signed) = layout(underlying_of(&def)?)?;
    let value = bits(value.as_i64()?, width);
    let mut members: Vec<(u64, String)> = def
        .fields
        .iter()
        .filter_map(|f| {
            let f = f.get();
            if !f.is_static() {
                return None;
            }
            let constant = f.constant.as_ref()?.decode()?.as_i64()?;
            Some((bits(constant, width), f.name.clone()))
        })
        .collect();
    // Ascending by unsigned value, as the runtime orders them.
    members.sort_by_key(|(v, _)| *v);
    if members.windows(2).any(|pair| pair[0].0 == pair[1].0) {
        return None;
    }
    if let Some((_, name)) = members.iter().find(|(v, _)| *v == value) {
        return Some(name.clone());
    }
    let number = || {
        Some(if signed {
            let shift = 64 - width;
            (((value << shift) as i64) >> shift).to_string()
        } else {
            value.to_string()
        })
    };
    if value == 0 || !def.has_attribute(SystemType::FlagsAttribute) {
        return number();
    }
    // Largest first, each member whose bits are all still set, until none
    // are left; a remainder no member covers makes it a number.
    let mut rest = value;
    let mut names = Vec::new();
    for (v, name) in members.iter().rev() {
        if *v != 0 && rest & v == *v {
            rest &= !v;
            names.push(name.as_str());
            if rest == 0 {
                break;
            }
        }
    }
    if rest != 0 {
        return number();
    }
    names.reverse();
    Some(names.join(", "))
}
