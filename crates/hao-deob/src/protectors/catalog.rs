//! Identification-only recognizers for obfuscators hao-deob can *detect* but does
//! not yet *deobfuscate*.
//!
//! Each entry is a [`MarkerProtector`] with a pure-metadata [`detect`](crate::protectors::detect)
//! fingerprint ported from de4dot and a no-op `deobfuscate` (the protector-agnostic
//! engine cleanup in the pipeline still runs). This gives `hao-deob` de4dot-style
//! *identification* across many protectors cheaply; when one gains real passes it
//! graduates to its own module like [`confuserex`](crate::protectors::confuserex).
//!
//! Only obfuscators with a clean, low-false-positive metadata tell live here.
//! Ones that need deep IL/heuristic detection (CodeFort, CodeWall, DeepSea,
//! dotNET Reactor, Eazfuscator, ILProtector, Mason, MaxtoCode, MPRESS, Obfuscar,
//! RATMalware, Rummage, Skater, DoubleZero) are tracked in the README roadmap.

use crate::prelude::*;
use crate::protectors::detect;

/// A detect-only [`Deobfuscator`]: recognizes a protector from metadata, with no
/// protector-specific passes yet.
pub struct MarkerProtector {
    name: &'static str,
    detect: fn(&Module) -> Detection,
}

impl Deobfuscator for MarkerProtector {
    fn name(&self) -> &str {
        self.name
    }

    fn detect(&self, module: &Module) -> Detection {
        (self.detect)(module)
    }

    fn deobfuscate(&self, _module: &mut Module) -> Result<()> {
        // Identification only — the pipeline's engine cleanup still runs.
        Ok(())
    }
}

/// Every identification-only recognizer, freshly boxed, in name order.
pub fn recognizers() -> Vec<Box<dyn Deobfuscator>> {
    RECOGNIZERS
        .iter()
        .map(|&(name, detect)| Box::new(MarkerProtector { name, detect }) as Box<dyn Deobfuscator>)
        .collect()
}

type Recognizer = (&'static str, fn(&Module) -> Detection);

const RECOGNIZERS: &[Recognizer] = &[
    ("Agile.NET", agile_net),
    ("Babel", babel),
    ("CodeVeil", codeveil),
    ("CryptoObfuscator", crypto_obfuscator),
    ("Dotfuscator", dotfuscator),
    ("Goliath.NET", goliath_net),
    ("Phoenix Protector", phoenix),
    ("SmartAssembly", smart_assembly),
    ("Spices.NET", spices_net),
    ("VirtualGuard", virtual_guard),
    ("Xenocode", xenocode),
];

fn certain_if(hit: bool) -> Detection {
    if hit {
        Detection::Certain
    } else {
        Detection::NotDetected
    }
}

fn heuristic_if(hit: bool) -> Detection {
    if hit {
        Detection::Heuristic
    } else {
        Detection::NotDetected
    }
}

// --- vendor marker attributes applied to the assembly/module (Certain) ---

fn agile_net(m: &Module) -> Detection {
    certain_if(detect::marker_attribute_contains(
        m,
        "SecureTeam.Attributes.ObfuscatedBy",
    ))
}

fn babel(m: &Module) -> Detection {
    certain_if(
        detect::has_type_named(m, "BabelAttribute")
            || detect::has_type_named(m, "BabelObfuscatorAttribute"),
    )
}

fn crypto_obfuscator(m: &Module) -> Detection {
    certain_if(detect::marker_attribute_contains(
        m,
        "ProtectedWithCryptoObfuscator",
    ))
}

fn dotfuscator(m: &Module) -> Detection {
    certain_if(detect::has_type_named(m, "DotfuscatorAttribute"))
}

fn goliath_net(m: &Module) -> Detection {
    certain_if(detect::marker_attribute_contains(m, "ObfuscatedByGoliath"))
}

fn smart_assembly(m: &Module) -> Detection {
    certain_if(detect::marker_attribute_contains(
        m,
        "SmartAssembly.Attributes.PoweredBy",
    ))
}

fn spices_net(m: &Module) -> Detection {
    certain_if(detect::marker_attribute_contains(m, "NineRays."))
}

fn xenocode(m: &Module) -> Detection {
    // Covers both namespaces' ProcessedByXenocode / ProcessedByXenoCode.
    certain_if(detect::marker_attribute_contains(m, "ProcessedByXeno"))
}

// --- injected-name / structural tells (Heuristic / name-exact) ---

fn phoenix(m: &Module) -> Detection {
    // Phoenix Protector injects types whose namespace both starts and ends with '?'.
    heuristic_if(detect::any_type_namespace(m, |ns| {
        ns.len() >= 2 && ns.starts_with('?') && ns.ends_with('?')
    }))
}

fn virtual_guard(m: &Module) -> Detection {
    // VirtualGuard's VM resources. (de4dot also matches a styled-unicode module
    // name; that exact codepoint string is deferred, so this stays Heuristic.)
    heuristic_if(detect::has_resource(m, "crocodile") || detect::has_resource(m, "spider"))
}

fn codeveil(m: &Module) -> Detection {
    // The distinctive injected `____KILL` type (a hint; CodeVeil's authoritative
    // tell is a deeper IL fingerprint, so only Heuristic here).
    heuristic_if(detect::has_type_named(m, "____KILL"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use hao::dotnet::entries::{CustomAttribute, CustomAttributeCtor};
    use hao::prelude::well_known::SystemType;
    use hao::prelude::*;

    fn module() -> Module {
        Module::new("App", ModuleKind::Dll, TargetRuntime::NetCore(9))
    }

    /// Defines `ns.name` as an attribute type and applies it to the assembly.
    fn stamp_attribute(m: &mut Module, ns: &str, name: &str) {
        let object = m.corlib_type(SystemType::Object).unwrap();
        let attr = m.add_type(TypeDef::new(TypeAttributes::Public, ns, name, Some(object)));
        let ctor = attr.add_method(Method::new(
            MethodFlags::Public | MethodFlags::SpecialName | MethodFlags::RTSpecialName,
            ".ctor",
            MethodSig::new_instance(TypeSig::VOID, vec![]),
        ));
        m.assembly
            .as_ref()
            .unwrap()
            .get_mut()
            .custom_attributes
            .push(CustomAttribute::without_arguments(
                CustomAttributeCtor::Method(ctor),
            ));
    }

    #[test]
    fn detects_cryptoobfuscator_by_attribute() {
        let mut m = module();
        stamp_attribute(
            &mut m,
            "CryptoObfuscator",
            "ProtectedWithCryptoObfuscatorAttribute",
        );
        assert_eq!(crypto_obfuscator(&m), Detection::Certain);
    }

    #[test]
    fn detects_phoenix_by_namespace() {
        let mut m = module();
        let object = m.corlib_type(SystemType::Object).unwrap();
        m.add_type(TypeDef::new(
            TypeAttributes::Public,
            "?abc?",
            "X",
            Some(object),
        ));
        assert_eq!(phoenix(&m), Detection::Heuristic);
    }

    #[test]
    fn clean_module_is_not_detected() {
        let m = module();
        assert!(recognizers()
            .iter()
            .all(|r| r.detect(&m) == Detection::NotDetected));
    }
}
