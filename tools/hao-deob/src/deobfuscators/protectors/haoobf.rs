//! The hao-obf deobfuscator.
//!
//! Reverses output from hao's own obfuscator (hao-obf): control-flow flattening
//! and constant/string encryption via the shared generic engine ([`generic_engine_trusting`]), plus its
//! guard/scaffolding strips. VM virtualization is undone before all of that, by
//! the producer-agnostic [`VmDevirt`].
//! hao-obf is a fully static protector, so everything it applies can be undone
//! without running the target.

use std::collections::HashSet;

use crate::deobfuscators::generic::VmDevirt;
use crate::deobfuscators::group::generic_engine_trusting;
use crate::detect;
use crate::engine::{compressor, deadcode};
use crate::prelude::*;
use hao::dotnet::entries::{CustomAttribute, Entry, TypeDef};
use hao::dotnet::il::{Instruction, OpCode};
use hao::prelude::well_known::{DebuggerMethod, WellKnownMethod};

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
        // Lift virtualized methods first, so the engine works on their real bodies
        // instead of evaluating calls through the interpreter. A VM that only the
        // engine uncovers is left to the `vm-devirt` built-in, later in the round.
        let mut changed = VmDevirt.deobfuscate(module, progress)?;
        // The shared generic engine handles hao-obf's masked switch dispatcher and
        // its `HaoStrings`/constant decoders.
        changed |= generic_engine_trusting(is_injected_type).deobfuscate(module, progress)?;
        // Strip the runtime guards hao-obf injects into `<Module>::.cctor`
        // (anti-debug / integrity / anti-tamper): a fresh image has no tamper
        // trailer, so a surviving check would fail at runtime.
        strip_module_cctor_checks(module);
        // Then drop the now-dead injected scaffolding types and the marker.
        remove_dead_scaffolding(module);
        // The strip/remove steps are terminal one-shots (idempotent on a second
        // pass), so the re-run signal is just whether the static passes changed
        // anything.
        Ok(changed)
    }
}

/// Removes hao-obf's injected `<Module>::.cctor` guards: the standalone
/// `call HaoIntegrity::Verify` (integrity + anti-tamper) and `call
/// Hao.AntiDump::Scrub` (anti-dump header scrub) calls, and the anti-debug
/// `call Debugger::get_IsAttached; brfalse L; ldc.i4.0; call Environment::Exit`
/// fragment, rewiring control to the real code. Any original module-initializer
/// tail is kept; a cctor left trivially empty is dropped.
fn strip_module_cctor_checks(module: &mut Module) {
    let Some(global) = module.global_type() else {
        return;
    };
    let Some(cctor) = global
        .get()
        .methods
        .iter()
        .find(|m| m.get().is_cctor())
        .cloned()
    else {
        return;
    };

    cctor.edit_body(|body| {
        let Ok(mut blocks) = Blocks::from_body(body) else {
            return;
        };
        let mut changed = false;

        // 1) Drop standalone guard calls (void, no args): the integrity/anti-tamper
        //    `HaoIntegrity::Verify` and the anti-dump `Hao.AntiDump::Scrub`.
        for id in blocks.block_ids() {
            let block = blocks.block_mut(id);
            let before = block.instructions.len();
            block.instructions.retain(|insn| {
                !is_call_named(insn, "HaoIntegrity", "Verify")
                    && !is_call_named(insn, "HaoAntiTamper", "Verify")
                    && !is_call_named(insn, "Hao.AntiDump", "Scrub")
            });
            changed |= block.instructions.len() != before;
        }

        // 2) Drop the anti-debug fragment. Its block ends in
        //    `call Debugger::get_IsAttached; brfalse L`; the taken (not-attached)
        //    edge goes to `L` (the real code), the fall-through to `ldc.i4.0;
        //    call Environment::Exit`. Rewire the block straight to `L` and let
        //    `remove_unreachable` drop the dead exit block.
        for i in blocks.block_ids() {
            let b = &blocks[i];
            let n = b.instructions.len();
            let is_fragment = n >= 2
                && matches!(
                    b.instructions[n - 1].opcode,
                    OpCode::Brfalse | OpCode::Brfalse_S
                )
                && b.instructions[n - 2]
                    .callee()
                    .and_then(|c| c.well_known_method())
                    == Some(WellKnownMethod::Debugger(DebuggerMethod::GetIsAttached))
                && b.targets().len() == 1;
            if is_fragment {
                let real = b.targets()[0];
                blocks.block_mut(i).instructions.truncate(n - 2);
                blocks.set_targets(i, Vec::new());
                blocks.set_fall_through(i, Some(real));
                changed = true;
            }
        }

        if changed {
            blocks.remove_unreachable();
            *body = blocks.to_body();
        }
    });

    // If the cctor is now a no-op (only unconditional jumps to `ret`, the
    // remnant of a folded opaque-field guard), remove it entirely.
    let trivial = cctor
        .edit_body(|body| {
            body.instructions.iter().all(|i| {
                matches!(
                    i.opcode,
                    OpCode::Ret | OpCode::Nop | OpCode::Br | OpCode::Br_S
                )
            })
        })
        .unwrap_or(false);
    if trivial {
        global.get_mut().methods.retain(|m| !m.get().is_cctor());
    }
}

/// Drops hao-obf's injected scaffolding types ([`is_injected_type`]) and the
/// `ObfuscatedByHao` marker once nothing live references them — so a
/// partially-reversed module never loses a type something still uses.
///
/// Liveness is seeded with every type we are *not* removing and propagated with
/// [`collect_type_refs`](deadcode::collect_type_refs), the same
/// signature-and-IL-aware reference walk the generic dead-type pass uses: a
/// removable type reached from a kept type is kept too. That matters for the
/// reference-proxy delegates — a `HaoDelegate_N` type is named only by a
/// `HaoProxies` field signature, so an IL-token-only walk would drop it while
/// that field (on a still-live `HaoProxies`) still refers to it, dangling the
/// signature.
#[allow(clippy::mutable_key_type)] // `Entry` keys hash/compare by pointer identity.
fn remove_dead_scaffolding(module: &mut Module) {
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
        .filter(|t| is_injected_type(&t.get()))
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
        let mut refs = Vec::new();
        deadcode::collect_type_refs(module, &t, &mut refs);
        for r in refs {
            if removable.contains(&r) && live.insert(r.clone()) {
                work.push(r);
            }
        }
    }

    deadcode::retain_types(module, |t| !removable.contains(t) || live.contains(t));
}

/// Whether `insn` is a call whose callee is `<type_full>::<name>`.
fn is_call_named(insn: &Instruction, type_full: &str, name: &str) -> bool {
    insn.callee().is_some_and(|t| {
        t.name() == name
            && t.declaring_type()
                .is_some_and(|d| d.full_name() == type_full)
    })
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
