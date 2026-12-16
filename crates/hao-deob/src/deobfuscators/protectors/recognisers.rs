//! Identification-only recognizers for obfuscators hao-deob can *detect* but does
//! not yet *deobfuscate*.
//!
//! Each entry is a [`MarkerProtector`] with a pure-metadata [`detect`](crate::detect)
//! fingerprint ported from de4dot and a no-op `deobfuscate` (the protector-agnostic
//! engine cleanup in the pipeline still runs). This gives `hao-deob` de4dot-style
//! *identification* across many protectors cheaply; when one gains real undo work it
//! graduates to its own module like [`confuserex`](super::confuserex).
//!
//! Only obfuscators with a clean, low-false-positive metadata tell live here.
//! Ones that need deep IL/heuristic detection (CodeFort, CodeWall, DeepSea,
//! dotNET Reactor, Eazfuscator, ILProtector, Mason, MaxtoCode, MPRESS, Obfuscar,
//! RATMalware, Rummage, Skater, DoubleZero) are tracked in the README roadmap.

use crate::deobfuscators::group::generic_engine;
use crate::detect;
use crate::prelude::*;

/// A metadata-fingerprinted [`Deobfuscator`]: detection from a marker, plus an
/// `action` run on a match. Obfuscators whose strings are a pure static decrypter
/// (Xenocode, Phoenix, Dotfuscator) use [`run_generic`], which the VM-based
/// constant fold reverses by executing the decrypter; the rest are identify-only
/// ([`identify_only`]) until they gain real undo work.
pub struct MarkerProtector {
    name: &'static str,
    detect: fn(&Module) -> Detection,
    action: fn(&mut Module, &mut dyn Progress) -> Result<bool>,
}

impl Deobfuscator for MarkerProtector {
    fn name(&self) -> &str {
        self.name
    }

    fn detect(&self, module: &Module) -> Detection {
        (self.detect)(module)
    }

    fn deobfuscate(&mut self, module: &mut Module, progress: &mut dyn Progress) -> Result<bool> {
        (self.action)(module, progress)
    }
}

/// Every recognizer, freshly boxed, in name order.
pub fn recognizers() -> Vec<Box<dyn Deobfuscator>> {
    RECOGNIZERS
        .iter()
        .map(|&(name, detect, action)| {
            Box::new(MarkerProtector {
                name,
                detect,
                action,
            }) as Box<dyn Deobfuscator>
        })
        .collect()
}

/// Identify-only: no protector-specific passes (the pipeline's engine cleanup
/// still runs afterwards). The detection itself is surfaced as a `Detected` event.
fn identify_only(_module: &mut Module, _progress: &mut dyn Progress) -> Result<bool> {
    Ok(false)
}

/// Runs the shared [`generic_engine`] — for protectors whose strings are a pure
/// static decrypter the engine reverses by executing it (Xenocode, Phoenix,
/// Dotfuscator).
fn run_generic(module: &mut Module, progress: &mut dyn Progress) -> Result<bool> {
    generic_engine().deobfuscate(module, progress)
}

type Recognizer = (
    &'static str,
    fn(&Module) -> Detection,
    fn(&mut Module, &mut dyn Progress) -> Result<bool>,
);

// Protectors with a self-contained (or field-RVA / embedded-resource keyed)
// string decrypter the VM can execute have graduated to their own modules —
// `confuserex`, `haoobf`, `agile_net`, `babel` — alongside the pure static
// decrypters reversed directly by `run_generic` below. The remaining entries are
// identify-only; each `// needs:` note says what capability a real deobfuscator
// would require (not yet modelled by the VM).
const RECOGNIZERS: &[Recognizer] = &[
    // needs: a deeper IL fingerprint, then control-flow/string passes.
    ("CodeVeil", codeveil, identify_only),
    // needs: DES/Deflate over an embedded resource + the assembly PublicKeyToken.
    ("CryptoObfuscator", crypto_obfuscator, identify_only),
    // Pure static string decrypters — the generic passes reverse them.
    ("Dotfuscator", dotfuscator, run_generic),
    // needs: a PKT-keyed RC4 resource reached through delegate `Invoke` dispatch.
    ("Goliath.NET", goliath_net, identify_only),
    ("Phoenix Protector", phoenix, run_generic),
    // needs: the per-call delegate-field token + zip/DES/AES resource decryption.
    ("SmartAssembly", smart_assembly, identify_only),
    // needs: 3DES + QuickLZ over a field-RVA blob (XOR-only variants are closer).
    ("Spices.NET", spices_net, identify_only),
    // needs: VM-resource decryption of its packed VM payload.
    ("VirtualGuard", virtual_guard, identify_only),
    ("Xenocode", xenocode, run_generic),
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
        let ctor = attr.add_method(Method::new_ctor(vec![]));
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
