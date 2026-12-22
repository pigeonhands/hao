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
//! Detection goes by the names hao-obf gives its marker attribute and
//! injected types, so a renamed build is not detected: force the
//! deobfuscator on one. Every transformation it then applies recognizes its
//! target by shape, never by name, except the last one: an injected type is
//! dropped by name, and only once nothing references it.

use std::collections::HashSet;

use crate::deobfuscators::generic::VmDevirt;
use crate::deobfuscators::group::generic_engine_trusting;
use crate::detect;
use crate::engine::{compressor, guards, scaffolding};
use crate::prelude::*;
use hao::dotnet::entries::{CustomAttribute, Entry, TypeDef};

/// hao-obf's injected runtime types with a fixed top-level (empty-namespace)
/// name. Once their effect is reversed, they are dead and removed if nothing
/// references them. The reference-proxy delegate types (`HaoDelegate_N`) are
/// matched by prefix instead (see [`is_injected_type`]), and the anti-dump
/// helper lives in the `Hao` namespace.
const INJECTED_TYPES: &[&str] = &[
    "HaoPool",
    "HaoStrings",
    "HaoProxies",
    "HaoGuard",
    "HaoIntegrity",
    "HaoAntiTamper",
    "HaoVm",
];

/// Whether `td` is one of hao-obf's injected scaffolding types: a fixed
/// empty-namespace name ([`INJECTED_TYPES`]), a `HaoDelegate_N` reference-proxy
/// delegate (empty namespace, generated with a numeric suffix), the `Hao.AntiDump`
/// anti-dump helper, or the `ObfuscatedByHao` marker attribute type.
fn is_injected_type(td: &TypeDef) -> bool {
    if td.name.contains("ObfuscatedByHao") {
        return true;
    }
    if td.namespace == "Hao" && td.name == "AntiDump" {
        return true;
    }
    td.namespace.is_empty()
        && (INJECTED_TYPES.contains(&td.name.as_str()) || td.name.starts_with("HaoDelegate_"))
}

/// Deobfuscator for assemblies protected with hao-obf.
pub struct HaoObf;

impl Deobfuscator for HaoObf {
    fn name(&self) -> &str {
        "hao-obf"
    }

    fn detect(&self, module: &Module) -> Detection {
        // hao-obf stamps an `ObfuscatedByHaoAttribute` on the module/assembly — a
        // precise, zero-false-positive signal, so a match is `Certain`.
        if detect::marker_attribute_contains(module, "ObfuscatedByHao") {
            return Detection::Certain;
        }
        // A compressor loader stub carries no marker (the marked, obfuscated
        // image is the *packed* payload). Recognize it by its loader shape so
        // the unpacker runs; confidence is `Heuristic` since the stub is a
        // generic packer form rather than a hao-obf-specific stamp.
        if compressor::is_loader_stub(module) {
            return Detection::Heuristic;
        }
        // The marker is off by default (a recognizable stamp is an
        // anti-obfuscation tell), so fall back to a shape fingerprint: hao-obf's
        // injected scaffolding types carry fixed `Hao`-prefixed names
        // ([`is_injected_type`]). This is best-effort — a full rename pass can
        // obscure the names, and pure data/inline passes (arithmetic, MBA,
        // opaque) inject no type at all — hence `Heuristic`, not `Certain`.
        if module
            .all_types()
            .iter()
            .any(|t| is_injected_type(&t.get()))
        {
            return Detection::Heuristic;
        }
        Detection::NotDetected
    }

    fn deobfuscate(&mut self, module: &mut Module, progress: &mut dyn Progress) -> Result<bool> {
        self.deobfuscate_with_options(module, &RunOptions::default(), progress)
    }

    fn deobfuscate_with_options(
        &mut self,
        module: &mut Module,
        options: &RunOptions,
        progress: &mut dyn Progress,
    ) -> Result<bool> {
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
        // Then drop the now-dead guard and scaffolding types and the marker.
        remove_dead_scaffolding(module, &guards.guard_types);
        // The strip/remove steps are terminal one-shots (idempotent on a second
        // pass), so the re-run signal is just whether the static passes changed
        // anything.
        Ok(changed)
    }
}

/// Drops hao-obf's injected scaffolding types ([`is_injected_type`]), the
/// types of the stripped guards (`guard_types`) and the `ObfuscatedByHao`
/// marker once nothing live references them — so a
/// partially-reversed module never loses a type something still uses.
///
/// Liveness is seeded with every type we are *not* removing and propagated with
/// [`Module::referenced_types`], the same
/// signature-and-IL-aware reference walk the generic dead-type pass uses: a
/// removable type reached from a kept type is kept too. That matters for the
/// reference-proxy delegates — a `HaoDelegate_N` type is named only by a
/// `HaoProxies` field signature, so an IL-token-only walk would drop it while
/// that field (on a still-live `HaoProxies`) still refers to it, dangling the
/// signature.
#[allow(clippy::mutable_key_type)] // `Entry` keys hash/compare by pointer identity.
fn remove_dead_scaffolding(module: &mut Module, guard_types: &[Entry<TypeDef>]) {
    // Strip the marker custom attribute first, so its attribute type becomes dead.
    let is_marker = |a: &CustomAttribute| a.type_name().contains("ObfuscatedByHao");
    module
        .module
        .get_mut()
        .custom_attributes
        .retain(|a| !is_marker(a));
    if let Some(asm) = module.assembly.as_ref() {
        asm.get_mut().custom_attributes.retain(|a| !is_marker(a));
    }

    let removable: HashSet<Entry<TypeDef>> = module
        .all_types()
        .into_iter()
        .filter(|t| is_injected_type(&t.get()) || guard_types.contains(t))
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
    fn detects_injected_shape_without_marker() {
        // With the marker off (opt-in), detection falls back to the injected-type
        // fingerprint — Heuristic, not Certain.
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

    #[test]
    fn recognises_injected_types() {
        let t = |ns: &str, name: &str| TypeDef::new(TypeAttributes::Public, ns, name, None);
        // Injected scaffolding.
        assert!(is_injected_type(&t("", "HaoVm")));
        assert!(is_injected_type(&t("", "HaoPool")));
        assert!(is_injected_type(&t("", "HaoProxies")));
        assert!(is_injected_type(&t("", "HaoDelegate_0")));
        assert!(is_injected_type(&t("", "HaoDelegate_42")));
        assert!(is_injected_type(&t("Hao", "AntiDump")));
        assert!(is_injected_type(&t("", "ObfuscatedByHaoAttribute")));
        // Not injected: user types, wrong namespace, or a near-miss name.
        assert!(!is_injected_type(&t("App", "Program")));
        assert!(!is_injected_type(&t("", "HaoDelegate"))); // no numeric suffix form
        assert!(!is_injected_type(&t("App", "HaoVm"))); // wrong namespace
        assert!(!is_injected_type(&t("", "AntiDump"))); // AntiDump lives in `Hao`
    }
}
