//! The ConfuserEx deobfuscator.
//!
//! ConfuserEx (and its derivatives — ConfuserEx2 and community forks) is a fully
//! static protector, so everything it applies can be undone without running the
//! target. This strategy detects a protected module and hosts its passes;
//! control-flow unflattening and constant/string decryption land here on top of
//! the protector-agnostic engine ([`crate::engine::cflow`], [`crate::engine::emul`]).

use crate::deobfuscators::group::generic_engine;
use crate::detect;
use crate::prelude::*;

/// Deobfuscator for assemblies protected with ConfuserEx or a derivative.
pub struct ConfuserEx;

impl Deobfuscator for ConfuserEx {
    fn name(&self) -> &str {
        "ConfuserEx"
    }

    fn detect(&self, module: &Module) -> Detection {
        // ConfuserEx stamps a `ConfusedByAttribute` on the module and/or the
        // assembly. That is the precise, zero-false-positive signal, so a match
        // is `Certain`; stripped samples need the structural heuristics (runtime
        // type shapes, the `koi` resource) which would report `Heuristic`.
        if detect::marker_attribute_contains(module, "ConfusedBy") {
            Detection::Certain
        } else {
            Detection::NotDetected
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
        // The shared generic engine (constant/string decryption, then control-flow
        // unflattening, and the block cleanup), run to a fixpoint.
        generic_engine().deobfuscate_with_options(module, options, progress)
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

    /// Stamps a `ConfusedByAttribute` on `module`'s assembly, as ConfuserEx does.
    fn stamp_confused_by(module: &mut Module) {
        let object = module.corlib_type(SystemType::Object).unwrap();
        let attr_type = module.add_type(TypeDef::new(
            TypeAttributes::Public,
            "",
            "ConfusedByAttribute",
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
    fn detects_confusedby_marker() {
        let mut module = bare_module();
        stamp_confused_by(&mut module);
        assert_eq!(ConfuserEx.detect(&module), Detection::Certain);
    }

    #[test]
    fn ignores_clean_module() {
        assert_eq!(ConfuserEx.detect(&bare_module()), Detection::NotDetected);
    }
}
