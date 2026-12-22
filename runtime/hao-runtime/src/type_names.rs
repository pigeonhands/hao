//! Parameter type names as callers may spell them: a full name
//! (`System.Int32`, `UnityEngine.Texture`) or a C# keyword (`int`, `nint`).

use std::borrow::Cow;

use hao::dotnet::signature::PrimitiveType;

/// The primitive a parameter type name spells: by its `System` name
/// (`System.Int32`) or its C# keyword (`int`, `nint`), and `intptr`/`uintptr`
/// for the native integers. `None` for any other name.
fn primitive_named(name: &str) -> Option<PrimitiveType> {
    match name {
        "intptr" => return Some(PrimitiveType::I),
        "uintptr" => return Some(PrimitiveType::U),
        _ => {}
    }
    match name.strip_prefix("System.") {
        Some(clr_name) => PrimitiveType::from_clr_name(clr_name)
            .filter(|primitive| primitive.clr_name() == Some(clr_name)),
        None => PrimitiveType::from_clr_name(name).filter(|primitive| primitive.keyword() == name),
    }
}

/// Whether two parameter type names name the same type: the same primitive
/// however each spells it (`int`, `System.Int32`), or else the same name.
#[cfg_attr(not(feature = "mono"), allow(dead_code))]
pub(crate) fn same_type_name(a: &str, b: &str) -> bool {
    match (primitive_named(a), primitive_named(b)) {
        (Some(a), Some(b)) => a == b,
        (None, None) => a == b,
        (Some(_), None) | (None, Some(_)) => false,
    }
}

/// `name` as a type's full name: a keyword becomes the `System` name it
/// stands for, anything else is kept.
#[cfg_attr(not(feature = "coreclr"), allow(dead_code))]
pub(crate) fn full_name(name: &str) -> Cow<'_, str> {
    match primitive_named(name).and_then(|primitive| primitive.clr_name()) {
        Some(clr_name) => Cow::Owned(format!("System.{clr_name}")),
        None => Cow::Borrowed(name),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keywords_and_system_names_spell_the_same_primitive() {
        assert!(same_type_name("int", "System.Int32"));
        assert!(same_type_name("nint", "System.IntPtr"));
        assert!(same_type_name("Game.Thing", "Game.Thing"));
        assert!(!same_type_name("Game.Int32", "int"));
        assert!(!same_type_name("Int32", "int"));
    }

    #[test]
    fn full_names_spell_out_keywords_only() {
        assert_eq!(full_name("int"), "System.Int32");
        assert_eq!(full_name("string"), "System.String");
        assert_eq!(full_name("System.Double"), "System.Double");
        assert_eq!(full_name("Game.Thing"), "Game.Thing");
    }
}
