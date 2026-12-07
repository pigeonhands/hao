//! The hao-obf deobfuscator.
//!
//! Reverses output from hao's own obfuscator (hao-obf): control-flow flattening
//! and constant/string encryption, via the shared static [`passes`]. hao-obf is a
//! fully static protector, so everything it applies can be undone without running
//! the target.

use crate::detect;
use crate::engine::passes;
use crate::prelude::*;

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
        passes::run(module, progress)
    }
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
