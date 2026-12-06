//! Shared, pure-metadata detection helpers for protector [`Deobfuscator`]s.
//!
//! Most obfuscators are recognized by a fingerprint in the metadata alone — a
//! marker custom attribute, or an injected runtime type/namespace — which these
//! helpers check without resolving references or running the target. Deeper,
//! IL-pattern-based detection stays in each protector's own module.
//!
//! [`Deobfuscator`]: crate::Deobfuscator

use hao::dotnet::entries::CustomAttribute;
use hao::Module;

/// Whether any custom attribute on the module or the assembly has a type whose
/// full name equals `full_name` (e.g. a marker like `"ConfusedByAttribute"`).
pub fn has_marker_attribute(module: &Module, full_name: &str) -> bool {
    marker_attribute(module, |n| n == full_name)
}

/// Like [`has_marker_attribute`], but matches when the attribute type name
/// *contains* `needle` (for markers with a version/namespace suffix).
pub fn marker_attribute_contains(module: &Module, needle: &str) -> bool {
    marker_attribute(module, |n| n.contains(needle))
}

fn marker_attribute(module: &Module, pred: impl Fn(&str) -> bool) -> bool {
    let any = |attrs: &[CustomAttribute]| attrs.iter().any(|a| pred(&a.type_name()));
    any(&module.module.get().custom_attributes)
        || module
            .assembly
            .as_ref()
            .is_some_and(|a| any(&a.get().custom_attributes))
}

/// Whether the module defines a type with the given `namespace.name`.
pub fn has_type(module: &Module, namespace: &str, name: &str) -> bool {
    module.all_types().iter().any(|t| {
        let t = t.get();
        t.namespace == namespace && t.name == name
    })
}

/// Whether any type's full name (`namespace.name`) contains `needle` — for
/// obfuscators that inject recognizably-named runtime types.
pub fn any_type_full_name_contains(module: &Module, needle: &str) -> bool {
    module
        .all_types()
        .iter()
        .any(|t| t.get().full_name().contains(needle))
}

/// Whether any type simple-name equals `name` (namespace-insensitive).
pub fn has_type_named(module: &Module, name: &str) -> bool {
    module.all_types().iter().any(|t| t.get().name == name)
}

/// Whether any defined type's namespace satisfies `pred` — for obfuscators whose
/// tell is an injected-namespace shape (e.g. Phoenix's `?…?` namespaces).
pub fn any_type_namespace(module: &Module, pred: impl Fn(&str) -> bool) -> bool {
    module.all_types().iter().any(|t| pred(&t.get().namespace))
}

/// Whether the module's own name equals `name` (e.g. VirtualGuard's styled name).
pub fn module_name_is(module: &Module, name: &str) -> bool {
    module.module.get().name == name
}

/// Whether the module declares a manifest resource named `name`.
pub fn has_resource(module: &Module, name: &str) -> bool {
    module.resources.iter().any(|r| r.get().name == name)
}
