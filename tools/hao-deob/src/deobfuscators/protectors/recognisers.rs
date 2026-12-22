//! Recognizers for obfuscators hao-deob can *detect* by a metadata fingerprint
//! and has no strategy of its own for.
//!
//! Each entry is a [`MarkerProtector`] with a pure-metadata [`detect`]
//! fingerprint. Most do nothing more (the protector-agnostic engine cleanup in
//! the pipeline still runs), which gives `hao-deob` *identification* across
//! many protectors cheaply; three run the shared generic engine, which
//! reverses their static string decrypters. One that gains undo work of its
//! own graduates to its own module like [`confuserex`](super::confuserex).
//!
//! Only obfuscators with a clean, low-false-positive metadata tell live here.
//! Ones that need deep IL/heuristic detection (CodeFort, CodeWall, DeepSea,
//! dotNET Reactor, Eazfuscator, ILProtector, Mason, MaxtoCode, MPRESS, Obfuscar,
//! RATMalware, Rummage, Skater, DoubleZero) are tracked in the README roadmap.

use crate::deobfuscators::group::generic_engine;
use crate::detect;
use crate::prelude::*;

/// A [`Deobfuscator`] that recognizes a protector by a metadata fingerprint.
///
/// [`MarkerProtector::new`] makes one for a protector that leaves a marker
/// type behind: it identifies the protector (a
/// [`Detected`](ProgressEvent::Detected) event) and changes nothing, which is
/// all a pipeline needs to tell its user what a module was protected with.
/// The built-in [recognizers] are the same thing over other fingerprints.
///
/// ```
/// use hao::prelude::*;
/// use hao_deob::{Detection, MarkerProtector, Pipeline};
///
/// fn main() -> Result<(), hao_deob::Error> {
///     let acme = || MarkerProtector::new("Acme", &["Acme.ProtectedByAcmeAttribute"]);
///
///     let mut module = Module::new("App", ModuleKind::Dll, TargetRuntime::NetCore(9));
///     assert!(Pipeline::new().with(acme()).detect(&module).is_empty());
///
///     module.add_static_class("Acme", "ProtectedByAcmeAttribute")?;
///     let found = Pipeline::new().with(acme()).detect(&module);
///     assert_eq!(found[0].name, "Acme");
///     assert_eq!(found[0].confidence, Detection::Certain);
///     Ok(())
/// }
/// ```
pub struct MarkerProtector {
    name: &'static str,
    fingerprint: Fingerprint,
    action: Action,
}

/// How a [`MarkerProtector`] recognizes its protector.
enum Fingerprint {
    /// A type with one of these full names, defined in the module or applied
    /// to it or its assembly as a custom attribute.
    MarkerTypes(&'static [&'static str]),
    /// Any other check of the metadata.
    Check(fn(&Module) -> Detection),
}

/// What a [`MarkerProtector`] does to a module it recognizes.
#[derive(Clone, Copy)]
enum Action {
    /// Nothing: the detection is the finding.
    IdentifyOnly,
    /// The shared [`generic_engine`], for a protector whose strings are a
    /// pure static decrypter the engine reverses by executing it.
    GenericEngine,
}

impl MarkerProtector {
    /// A recognizer named `name` for a protector that marks its output with
    /// a type: a module is [`Certain`](Detection::Certain)ly its output when
    /// it defines a type whose full name (`Namespace.Name`) is one of
    /// `marker_type_names`, or when the module or its assembly carries a
    /// custom attribute of such a type. It identifies and changes nothing.
    pub fn new(name: &'static str, marker_type_names: &'static [&'static str]) -> Self {
        Self {
            name,
            fingerprint: Fingerprint::MarkerTypes(marker_type_names),
            action: Action::IdentifyOnly,
        }
    }
}

impl Deobfuscator for MarkerProtector {
    fn name(&self) -> &str {
        self.name
    }

    fn detect(&self, module: &Module) -> Detection {
        match self.fingerprint {
            Fingerprint::MarkerTypes(names) => certain_if(names.iter().any(|name| {
                detect::has_type_with_full_name(module, name)
                    || detect::has_marker_attribute(module, name)
            })),
            Fingerprint::Check(check) => check(module),
        }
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
        match self.action {
            Action::IdentifyOnly => Ok(false),
            Action::GenericEngine => {
                generic_engine().deobfuscate_with_options(module, options, progress)
            }
        }
    }
}

/// Every recognizer, freshly boxed, in name order.
pub fn recognizers() -> Vec<Box<dyn Deobfuscator>> {
    RECOGNIZERS
        .iter()
        .map(|&(name, check, action)| {
            Box::new(MarkerProtector {
                name,
                fingerprint: Fingerprint::Check(check),
                action,
            }) as Box<dyn Deobfuscator>
        })
        .collect()
}

type Recognizer = (&'static str, fn(&Module) -> Detection, Action);

/// Identify-only: the pipeline's cleanup still runs afterwards.
const IDENTIFY_ONLY: Action = Action::IdentifyOnly;
/// Pure static string decrypters, which the generic engine reverses.
const RUN_GENERIC: Action = Action::GenericEngine;

// Protectors with a self-contained (or field-RVA / embedded-resource keyed)
// string decrypter the VM can execute have graduated to their own modules —
// `confuserex`, `haoobf`, `agile_net`, `babel` — alongside the pure static
// decrypters reversed directly by `RUN_GENERIC` below. The remaining entries are
// identify-only; each `// needs:` note says what capability a real deobfuscator
// would require (not yet modelled by the VM).
const RECOGNIZERS: &[Recognizer] = &[
    // needs: a deeper IL fingerprint, then control-flow/string passes.
    ("CodeVeil", codeveil, IDENTIFY_ONLY),
    // needs: DES/Deflate over an embedded resource + the assembly PublicKeyToken.
    ("CryptoObfuscator", crypto_obfuscator, IDENTIFY_ONLY),
    // Pure static string decrypters — the generic passes reverse them.
    ("Dotfuscator", dotfuscator, RUN_GENERIC),
    // needs: a PKT-keyed RC4 resource reached through delegate `Invoke` dispatch.
    ("Goliath.NET", goliath_net, IDENTIFY_ONLY),
    ("Phoenix Protector", phoenix, RUN_GENERIC),
    // needs: the per-call delegate-field token + zip/DES/AES resource decryption.
    ("SmartAssembly", smart_assembly, IDENTIFY_ONLY),
    // needs: 3DES + QuickLZ over a field-RVA blob (XOR-only variants are closer).
    ("Spices.NET", spices_net, IDENTIFY_ONLY),
    // needs: VM-resource decryption of its packed VM payload.
    ("VirtualGuard", virtual_guard, IDENTIFY_ONLY),
    ("Xenocode", xenocode, RUN_GENERIC),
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
    // VirtualGuard's VM resources. (A styled-unicode module name is another tell;
    // matching it is deferred, so this stays Heuristic.)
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
