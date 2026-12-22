//! Protector-agnostic dead-type cleanup by reachability.
//!
//! After the other passes strip an obfuscator's scaffolding down to dead code,
//! whole helper types are often left behind unreferenced. This pass removes the
//! top-level types that are **unreachable** from the module's real surface, so
//! the result carries no orphan metadata — generalizing the old hardcoded
//! injected-type name list to any protector's leftovers.
//!
//! It is deliberately conservative: a type is a *root* (always kept) if it is
//! externally visible (a protected nested type of a public type included), the
//! global `<Module>` type, the entry point's type, or referenced by a
//! module/assembly attribute; and reachability then follows every reference a
//! kept type makes ([`Module::referenced_types`]): its metadata, its members'
//! signatures, their IL and their attributes. Only a non-visible type that
//! nothing reachable mentions is removed, so no public contract and nothing
//! still referenced is ever dropped. An assembly with friends
//! (`[InternalsVisibleTo]`) exposes its internal types too, so the pass removes
//! nothing there.
//!
//! Limitations (shared with every static remover): a type reached only through
//! reflection is not seen as reachable. Because only non-visible types are ever
//! removed, a protector's *public* scaffolding (e.g. hao-obf's) still needs its
//! own protector-specific removal — stripping public types wholesale would not be
//! conservative.

use std::collections::HashSet;

use hao::dotnet::entries::{Entry, TypeDef};
use hao::prelude::well_known::SystemRuntimeCompilerServicesType;
use hao::Module;

/// Removes top-level types unreachable from the module's roots (see the module
/// docs). Returns how many top-level types were removed. Never removes an
/// externally-visible type, the global type, the entry type, or anything a kept
/// type references.
#[allow(clippy::mutable_key_type)] // `Entry` keys hash/compare by pointer identity.
pub fn remove_unreachable_types(module: &mut Module) -> usize {
    // A friend assembly may use any internal type.
    if has_friend_assemblies(module) {
        return 0;
    }
    let mut reachable: HashSet<Entry<TypeDef>> = HashSet::new();
    let mut work: Vec<Entry<TypeDef>> = Vec::new();

    let mark = |t: Entry<TypeDef>, reachable: &mut HashSet<Entry<TypeDef>>, work: &mut Vec<_>| {
        if reachable.insert(t.clone()) {
            work.push(t);
        }
    };

    // Roots: every visible type, the global type, the entry type, and the types
    // of any module/assembly custom attribute.
    for t in module.all_types() {
        if t.get().is_visible() {
            mark(t, &mut reachable, &mut work);
        }
    }
    if let Some(global) = module.global_type() {
        mark(global, &mut reachable, &mut work);
    }
    if let Some(ep) = &module.entry_point {
        if let Some(dt) = ep.get().declaring_type.upgrade() {
            mark(dt, &mut reachable, &mut work);
        }
    }
    let mut roots = Vec::new();
    for ca in &module.module.get().custom_attributes {
        roots.extend(module.types_named_by_attribute(ca));
    }
    if let Some(asm) = module.assembly.as_ref() {
        for ca in &asm.get().custom_attributes {
            roots.extend(module.types_named_by_attribute(ca));
        }
    }
    for t in roots {
        mark(t, &mut reachable, &mut work);
    }

    // Propagate: follow every reference a reachable type makes.
    while let Some(t) = work.pop() {
        for r in module.referenced_types(&t) {
            mark(r, &mut reachable, &mut work);
        }
    }

    module.retain_types(|t| reachable.contains(t))
}

/// Whether the assembly names a friend (`[InternalsVisibleTo]`).
fn has_friend_assemblies(module: &Module) -> bool {
    module.assembly.as_ref().is_some_and(|asm| {
        asm.get()
            .custom_attributes
            .iter()
            .any(|ca| ca.is_type(SystemRuntimeCompilerServicesType::InternalsVisibleToAttribute))
    })
}

#[cfg(test)]
mod tests;
