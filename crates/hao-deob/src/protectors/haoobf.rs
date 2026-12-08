//! The hao-obf deobfuscator.
//!
//! Reverses output from hao's own obfuscator (hao-obf): control-flow flattening
//! and constant/string encryption, via the shared static [`passes`]. hao-obf is a
//! fully static protector, so everything it applies can be undone without running
//! the target.

use crate::detect;
use crate::engine::passes;
use crate::prelude::*;
use hao::dotnet::entries::{CustomAttribute, Entry, TypeDef, TypeDefOrRef};
use hao::dotnet::il::{Instruction, OpCode, Operand};

/// hao-obf's injected runtime types (top-level, empty namespace). Once their
/// effect is reversed, they are dead and removed if nothing references them.
const INJECTED_TYPES: &[&str] = &[
    "HaoPool",
    "HaoStrings",
    "HaoProxies",
    "HaoGuard",
    "HaoIntegrity",
];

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
            Detection::Certain
        } else {
            Detection::NotDetected
        }
    }

    fn deobfuscate(&self, module: &mut Module, progress: &mut dyn Progress) -> Result<()> {
        // The shared static passes handle hao-obf's masked switch dispatcher and
        // its `HaoStrings`/constant decoders; the pipeline's generic cleanup runs
        // afterwards.
        passes::run(module, progress)?;
        // Strip the runtime guards hao-obf injects into `<Module>::.cctor`
        // (anti-debug / integrity / anti-tamper): a fresh image has no tamper
        // trailer, so a surviving check would fail at runtime.
        strip_module_cctor_checks(module);
        // Then drop the now-dead injected scaffolding types and the marker.
        remove_dead_scaffolding(module);
        Ok(())
    }
}

/// Removes hao-obf's injected `<Module>::.cctor` guards: the standalone
/// `call HaoIntegrity::Verify` checks (integrity + anti-tamper) and the
/// anti-debug `call Debugger::get_IsAttached; brfalse L; ldc.i4.0;
/// call Environment::Exit` fragment, rewiring control to the real code. Any
/// original module-initializer tail is kept; a cctor left trivially empty is
/// dropped.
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
        let mut blocks = Blocks::from_body(body);
        let mut changed = false;

        // 1) Drop standalone `call HaoIntegrity::Verify` (void, no args).
        for block in &mut blocks.blocks {
            let before = block.instructions.len();
            block
                .instructions
                .retain(|insn| !is_call_named(insn, "HaoIntegrity", "Verify"));
            changed |= block.instructions.len() != before;
        }

        // 2) Drop the anti-debug fragment. Its block ends in
        //    `call Debugger::get_IsAttached; brfalse L`; the taken (not-attached)
        //    edge goes to `L` (the real code), the fall-through to `ldc.i4.0;
        //    call Environment::Exit`. Rewire the block straight to `L` and let
        //    `remove_unreachable` drop the dead exit block.
        for i in 0..blocks.blocks.len() {
            let b = &blocks.blocks[i];
            let n = b.instructions.len();
            let is_fragment = n >= 2
                && matches!(
                    b.instructions[n - 1].opcode,
                    OpCode::Brfalse | OpCode::Brfalse_S
                )
                && is_call_named(
                    &b.instructions[n - 2],
                    "System.Diagnostics.Debugger",
                    "get_IsAttached",
                )
                && b.targets.len() == 1;
            if is_fragment {
                let real = b.targets[0];
                let b = &mut blocks.blocks[i];
                b.instructions.truncate(n - 2);
                b.fall_through = Some(real);
                b.targets.clear();
                changed = true;
            }
        }

        if changed {
            blocks.recompute_sources();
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

/// Drops the injected scaffolding types ([`INJECTED_TYPES`] plus the
/// `ObfuscatedByHaoAttribute` marker) once nothing live references them — so a
/// partially-reversed module never loses a type something still calls.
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

    // The set of types we would remove: the injected runtime types + the marker.
    let removable: Vec<Entry<TypeDef>> = module
        .all_types()
        .into_iter()
        .filter(|t| {
            let td = t.get();
            (td.namespace.is_empty() && INJECTED_TYPES.contains(&td.name.as_str()))
                || td.name.contains("ObfuscatedByHao")
        })
        .collect();
    let is_removable = |t: &Entry<TypeDef>| removable.iter().any(|r| r.ptr_eq(t));

    // A removable type is live if a method *outside* the removable set references
    // it (a reference from one removable type to another does not keep it alive).
    let mut live: Vec<Entry<TypeDef>> = Vec::new();
    for method in module.all_methods() {
        let owned_by_removable = method
            .get()
            .declaring_type
            .upgrade()
            .is_some_and(|o| is_removable(&o));
        if owned_by_removable {
            continue;
        }
        let Some(body) = method.get().body.clone() else {
            continue;
        };
        for insn in &body.instructions {
            if let Operand::Token(tok) = &insn.operand {
                if let Some(t) = referenced_removable(tok, &removable) {
                    if !live.iter().any(|l| l.ptr_eq(&t)) {
                        live.push(t);
                    }
                }
            }
        }
    }

    module
        .types
        .retain(|t| !is_removable(t) || live.iter().any(|l| l.ptr_eq(t)));
}

/// The removable type a call/field/type token refers to, if any.
fn referenced_removable(tok: &MemberToken, removable: &[Entry<TypeDef>]) -> Option<Entry<TypeDef>> {
    let in_removable = |t: &Entry<TypeDef>| removable.iter().find(|r| r.ptr_eq(t)).cloned();
    if let MemberToken::TypeDef(t) = tok {
        if let Some(found) = in_removable(t) {
            return Some(found);
        }
    }
    if let Some(TypeDefOrRef::TypeDef(t)) = tok.declaring_type() {
        return in_removable(&t);
    }
    None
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
        let ctor = attr_type.add_method(Method::new(
            MethodFlags::Public | MethodFlags::SpecialName | MethodFlags::RTSpecialName,
            ".ctor",
            MethodSig::new_instance(TypeSig::VOID, vec![]),
        ));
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
}
