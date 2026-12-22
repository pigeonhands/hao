//! The hao-obf deobfuscator.
//!
//! Reverses output from hao's own obfuscator (hao-obf): control-flow flattening
//! and constant/string encryption via the shared generic engine
//! ([`generic_engine_trusting`], which treats the statics of any
//! [static holder](scaffolding::is_static_holder) as private to the module),
//! and the checks guarding the module initializer
//! ([`guards::strip_module_initializer_guards`]). VM virtualization is undone
//! before all of that, by the producer-agnostic [`VmDevirt`].
//!
//! Nothing it does depends on a name hao-obf chose. A module is recognized
//! by what protecting it leaves behind:
//!
//! - a loader stub ([`compressor::is_loader_stub`]);
//! - a VM interpreter ([`vm::present`]);
//! - checks guarding the module initializer
//!   ([`guards::has_module_initializer_guards`]);
//! - a helper type used the way only generated code uses one
//!   (`scaffolding::helpers_by_use`): string decoders always called with a
//!   literal, a pool of constants always read at a constant index, call
//!   proxies over delegate types nothing else names, forwarders called from
//!   one place each.
//!
//! The names are a hint on top: the `ObfuscatedByHao` marker attribute, which
//! exists to be recognized, makes the detection certain, and an injected
//! type under its original name is enough where the shapes above say nothing
//! (a key holder for opaque predicates is, by shape, any static class with
//! one integer field).
//!
//! Once the engine has run, a helper the module used before and nothing
//! references any more is dropped, again by shape
//! (`scaffolding::helpers_among`).

use std::collections::HashSet;

use crate::deobfuscators::generic::VmDevirt;
use crate::deobfuscators::group::generic_engine_trusting;
use crate::detect;
use crate::engine::{compressor, guards, scaffolding, vm};
use crate::prelude::*;
use hao::dotnet::entries::{CustomAttribute, Entry, TypeDef};

/// The marker attribute hao-obf stamps on a module when asked to.
const MARKER: &str = "ObfuscatedByHao";

/// The names hao-obf gives the types it injects at the top level, with no
/// namespace.
const INJECTED_TYPE_NAMES: &[&str] = &[
    "HaoPool",
    "HaoStrings",
    "HaoProxies",
    "HaoGuard",
    "HaoIntegrity",
    "HaoAntiTamper",
    "HaoVm",
];

/// Whether `td` carries a name hao-obf gives an injected type: one of
/// [`INJECTED_TYPE_NAMES`], a `HaoDelegate_N` call-proxy delegate, the
/// `Hao.AntiDump` helper, or the marker attribute's type. A hint for
/// detection only: a build may name them anything.
fn has_injected_type_name(td: &TypeDef) -> bool {
    if td.name.contains(MARKER) {
        return true;
    }
    if td.namespace == "Hao" && td.name == "AntiDump" {
        return true;
    }
    td.namespace.is_empty()
        && (INJECTED_TYPE_NAMES.contains(&td.name.as_str()) || td.name.starts_with("HaoDelegate_"))
}

/// Deobfuscator for assemblies protected with hao-obf.
pub struct HaoObf;

impl Deobfuscator for HaoObf {
    fn name(&self) -> &str {
        "hao-obf"
    }

    fn detect(&self, module: &Module) -> Detection {
        // The marker exists to be recognized, so a match is `Certain`.
        if detect::marker_attribute_contains(module, MARKER) {
            return Detection::Certain;
        }
        // Everything else is a shape other producers could share, hence
        // `Heuristic`. Protections that only rewrite code in place
        // (arithmetic, MBA, opaque predicates, flattening) leave no type
        // behind and are the generic steps' to undo, detected or not.
        let by_shape = compressor::is_loader_stub(module)
            || vm::present(module)
            || guards::has_module_initializer_guards(module)
            || !scaffolding::helpers_by_use(module).is_empty();
        let by_name = || {
            module
                .all_types()
                .iter()
                .any(|ty| has_injected_type_name(&ty.get()))
        };
        if by_shape || by_name() {
            return Detection::Heuristic;
        }
        Detection::NotDetected
    }

    fn deobfuscate(&mut self, module: &mut Module, progress: &mut dyn Progress) -> Result<bool> {
        self.deobfuscate_with_options(module, &RunOptions::default(), progress)
    }

    #[allow(clippy::mutable_key_type)] // `Entry` keys hash/compare by pointer identity.
    fn deobfuscate_with_options(
        &mut self,
        module: &mut Module,
        options: &RunOptions,
        progress: &mut dyn Progress,
    ) -> Result<bool> {
        // A holder in use now that the run leaves unreferenced, and that
        // turns out to be a helper once the engine has cleaned it, is dropped.
        let holders_in_use = scaffolding::holders_in_use(module);
        // Lift virtualized methods first, so the engine works on their real bodies
        // instead of evaluating calls through the interpreter. A VM that only the
        // engine uncovers is left to the `vm-devirt` built-in, later in the round.
        let mut changed = VmDevirt.deobfuscate(module, progress)?;
        // The shared generic engine handles hao-obf's masked switch dispatcher and
        // its `HaoStrings`/constant decoders.
        changed |= generic_engine_trusting(scaffolding::is_static_holder)
            .deobfuscate_with_options(module, options, progress)?;
        // Strip the checks guarding the module initializer (debugger, integrity,
        // dump): the cleaned image is not the one they were computed over, so
        // a surviving check would fail at run time.
        let guards = guards::strip_module_initializer_guards(module);
        // Then drop the now-dead guard and helper types and the marker.
        let mut helpers = scaffolding::helpers_among(module, &holders_in_use);
        helpers.extend(guards.guard_types);
        remove_dead_scaffolding(module, helpers);
        // The strip/remove steps are terminal one-shots (idempotent on a second
        // pass), so the re-run signal is just whether the static passes changed
        // anything.
        Ok(changed)
    }
}

/// Drops the `helpers` nothing live references any more, with the marker
/// attribute and its type — so a partially-reversed module never loses a
/// type something still uses.
///
/// Liveness is seeded with every type that isn't a candidate and propagated
/// with [`Module::referenced_types`], the same signature-and-IL-aware
/// reference walk the generic dead-type pass uses: a candidate reached from a
/// kept type is kept too. That matters for call-proxy delegates: such a type
/// is named only by a field signature of its proxy holder, so an
/// IL-token-only walk would drop it while that field (on a still-live
/// holder) refers to it, dangling the signature.
#[allow(clippy::mutable_key_type)] // `Entry` keys hash/compare by pointer identity.
fn remove_dead_scaffolding(module: &mut Module, helpers: HashSet<Entry<TypeDef>>) {
    // Strip the marker custom attribute first, so its attribute type becomes dead.
    let is_marker = |a: &CustomAttribute| a.type_name().contains(MARKER);
    module
        .module
        .get_mut()
        .custom_attributes
        .retain(|a| !is_marker(a));
    if let Some(asm) = module.assembly.as_ref() {
        asm.get_mut().custom_attributes.retain(|a| !is_marker(a));
    }

    // A type nested in a candidate goes with it.
    let removable: HashSet<Entry<TypeDef>> = module
        .types
        .iter()
        .filter(|ty| helpers.contains(ty) || ty.get().name.contains(MARKER))
        .flat_map(|ty| ty.with_nested())
        .collect();
    if removable.is_empty() {
        return;
    }

    // Seed liveness with every kept (non-removable) type, then follow references
    // to a fixpoint. A removable type reached from a kept one is kept too; one
    // reached only from other removable types stays dead.
    let mut live: HashSet<Entry<TypeDef>> = HashSet::new();
    let mut work: Vec<Entry<TypeDef>> = module
        .all_types()
        .into_iter()
        .filter(|t| !removable.contains(t))
        .collect();
    while let Some(t) = work.pop() {
        for r in module.referenced_types(&t) {
            if removable.contains(&r) && live.insert(r.clone()) {
                work.push(r);
            }
        }
    }

    module.retain_types(|t| !removable.contains(t) || live.contains(t));
}

#[cfg(test)]
mod tests {
    use super::*;
    use hao::dotnet::entries::CustomAttributeCtor;
    use hao::prelude::well_known::SystemType;
    use hao::prelude::*;

    fn bare_module() -> Module {
        Module::new("App", ModuleKind::Dll, TargetRuntime::NetCore(9))
    }

    /// Stamps an `ObfuscatedByHaoAttribute` on `module`'s assembly, as hao-obf does.
    fn stamp_marker(module: &mut Module) {
        let object = module.corlib_type(SystemType::Object).unwrap();
        let attr_type = module.add_type(TypeDef::new(
            TypeAttributes::Public,
            "",
            "ObfuscatedByHaoAttribute",
            Some(object),
        ));
        let ctor = attr_type.add_method(Method::new_ctor(vec![]));
        module
            .assembly
            .as_ref()
            .unwrap()
            .get_mut()
            .custom_attributes
            .push(CustomAttribute::without_arguments(
                CustomAttributeCtor::Method(ctor),
            ));
    }

    #[test]
    fn detects_marker() {
        let mut module = bare_module();
        stamp_marker(&mut module);
        assert_eq!(HaoObf.detect(&module), Detection::Certain);
    }

    #[test]
    fn ignores_clean_module() {
        assert_eq!(HaoObf.detect(&bare_module()), Detection::NotDetected);
    }

    #[test]
    fn an_injected_type_name_is_a_hint() {
        // A type under a name hao-obf gives one, with none of the shapes.
        let mut module = bare_module();
        let object = module.corlib_type(SystemType::Object).unwrap();
        module.add_type(TypeDef::new(
            TypeAttributes::Public,
            "",
            "HaoVm",
            Some(object),
        ));
        assert_eq!(HaoObf.detect(&module), Detection::Heuristic);
    }

    /// A public static class of decoder shape that nothing in the module
    /// calls is the application's to keep, for whoever references the module.
    #[test]
    fn a_helper_shaped_type_the_module_never_used_is_kept() {
        let mut module = bare_module();
        let api = module.add_static_class("App", "Text").unwrap();
        api.add_method(
            Method::public_static(
                "Trimmed",
                MethodSig::new_static(TypeSig::STRING, vec![TypeSig::STRING]),
            )
            .with_body(hao::dotnet::il::Emitter::build(|e| {
                e.ldarg(0).ret();
            })),
        );
        assert_eq!(HaoObf.detect(&module), Detection::NotDetected);
        HaoObf
            .deobfuscate(&mut module, &mut crate::pipeline::NoProgress)
            .unwrap();
        assert!(module.types.contains(&api));
    }

    #[test]
    fn recognises_injected_type_names() {
        let t = |ns: &str, name: &str| TypeDef::new(TypeAttributes::Public, ns, name, None);
        // Injected scaffolding.
        assert!(has_injected_type_name(&t("", "HaoVm")));
        assert!(has_injected_type_name(&t("", "HaoPool")));
        assert!(has_injected_type_name(&t("", "HaoProxies")));
        assert!(has_injected_type_name(&t("", "HaoDelegate_0")));
        assert!(has_injected_type_name(&t("", "HaoDelegate_42")));
        assert!(has_injected_type_name(&t("Hao", "AntiDump")));
        assert!(has_injected_type_name(&t("", "ObfuscatedByHaoAttribute")));
        // Not injected: user types, wrong namespace, or a near-miss name.
        assert!(!has_injected_type_name(&t("App", "Program")));
        assert!(!has_injected_type_name(&t("", "HaoDelegate"))); // no numeric suffix form
        assert!(!has_injected_type_name(&t("App", "HaoVm"))); // wrong namespace
        assert!(!has_injected_type_name(&t("", "AntiDump"))); // AntiDump lives in `Hao`
    }
}
