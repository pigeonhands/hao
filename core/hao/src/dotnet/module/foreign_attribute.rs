//! Moving a custom attribute's arguments to another module. Type names in
//! the blob (`typeof` arguments and enum types) that carry no assembly
//! resolve against the attribute's own assembly, so once the attribute is
//! applied in another assembly, the names of the source assembly's types
//! must be qualified with it.

use super::Module;
use crate::dotnet::entries::{
    serialized_type_name::SerializedTypeName, Assembly, CAType, CAValue, CustomAttributeValue,
};

/// Qualifies, in place, every type name in `value` that names a type defined
/// in `source` without an assembly, returning whether any did. A no-op for a
/// module without an assembly manifest.
pub(super) fn qualify_source_type_names(value: &mut CustomAttributeValue, source: &Module) -> bool {
    let Some(assembly) = &source.assembly else {
        return false;
    };
    let assembly_name = assembly_display_name(&assembly.get());
    let qualify = Qualifier {
        source,
        assembly_name: &assembly_name,
        changed: std::cell::Cell::new(false),
    };
    for argument in &mut value.fixed {
        qualify.value(argument);
    }
    for named in &mut value.named {
        qualify.ca_type(&mut named.ty);
        qualify.value(&mut named.value);
    }
    qualify.changed.get()
}

/// `Name, Version=1.2.3.4, Culture=neutral, PublicKeyToken=0123456789abcdef`.
/// The token of a strong-named assembly needs SHA-1, so without the
/// `signing` feature it is left out.
fn assembly_display_name(assembly: &Assembly) -> String {
    let culture = if assembly.culture.is_empty() {
        "neutral"
    } else {
        &assembly.culture
    };
    let mut name = format!(
        "{}, Version={}, Culture={}",
        assembly.name, assembly.version, culture
    );
    if assembly.public_key.is_empty() {
        name.push_str(", PublicKeyToken=null");
    } else if let Some(token) = public_key_token(&assembly.public_key) {
        name.push_str(", PublicKeyToken=");
        for byte in token {
            name.push_str(&format!("{byte:02x}"));
        }
    }
    name
}

/// The last eight bytes of the key's SHA-1 hash, reversed.
#[cfg(feature = "signing")]
fn public_key_token(public_key: &[u8]) -> Option<[u8; 8]> {
    use sha1::Digest;
    let hash = sha1::Sha1::digest(public_key);
    let mut token: [u8; 8] = hash[hash.len() - 8..].try_into().ok()?;
    token.reverse();
    Some(token)
}

#[cfg(not(feature = "signing"))]
fn public_key_token(_public_key: &[u8]) -> Option<[u8; 8]> {
    None
}

struct Qualifier<'a> {
    source: &'a Module,
    assembly_name: &'a str,
    changed: std::cell::Cell<bool>,
}

impl Qualifier<'_> {
    fn value(&self, value: &mut CAValue) {
        match value {
            CAValue::Type(Some(name)) => self.name(name),
            CAValue::Enum { type_name, value } => {
                self.name(type_name);
                self.value(value);
            }
            CAValue::Boxed(inner) => self.value(inner),
            CAValue::Array { element, values } => {
                self.ca_type(element);
                for value in values.iter_mut().flatten() {
                    self.value(value);
                }
            }
            CAValue::Type(None)
            | CAValue::Bool(_)
            | CAValue::Char(_)
            | CAValue::I1(_)
            | CAValue::U1(_)
            | CAValue::I2(_)
            | CAValue::U2(_)
            | CAValue::I4(_)
            | CAValue::U4(_)
            | CAValue::I8(_)
            | CAValue::U8(_)
            | CAValue::R4(_)
            | CAValue::R8(_)
            | CAValue::String(_) => {}
        }
    }

    fn ca_type(&self, ty: &mut CAType) {
        match ty {
            CAType::Enum { type_name, .. } => self.name(type_name),
            CAType::SzArray(element) => self.ca_type(element),
            CAType::Primitive(_) | CAType::Type | CAType::Object => {}
        }
    }

    /// Rewrites `name` if any part of it needed qualifying.
    fn name(&self, name: &mut String) {
        let Some(mut parsed) = SerializedTypeName::parse(name) else {
            return;
        };
        if self.parsed(&mut parsed) {
            *name = parsed.to_string();
            self.changed.set(true);
        }
    }

    /// Qualifies `name` and its generic arguments; whether anything changed.
    fn parsed(&self, name: &mut SerializedTypeName) -> bool {
        let mut changed = false;
        for argument in &mut name.generic_args {
            changed |= self.parsed(argument);
        }
        if name.assembly.is_none() && self.defined_in_source(name) {
            name.assembly = Some(self.assembly_name.to_string());
            changed = true;
        }
        changed
    }

    fn defined_in_source(&self, name: &SerializedTypeName) -> bool {
        let Some(mut ty) = self.source.find_type(name.namespace_and_name()) else {
            return false;
        };
        for nested in name.nested_names() {
            let next = ty
                .get()
                .nested_types
                .iter()
                .find(|t| t.get().name == *nested)
                .cloned();
            match next {
                Some(next) => ty = next,
                None => return false,
            }
        }
        true
    }
}
