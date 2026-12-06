//! The ConfuserEx deobfuscator.
//!
//! ConfuserEx (and its derivatives — ConfuserEx2 and community forks) is a fully
//! static protector, so everything it applies can be undone without running the
//! target. This strategy detects a protected module and hosts its passes;
//! control-flow unflattening and constant/string decryption land here on top of
//! the protector-agnostic engine ([`crate::engine::cflow`], [`crate::engine::emul`]).

pub mod control_flow;

use hao::dotnet::entries::CustomAttribute;
use hao::Module;

use crate::engine::blocks::Blocks;
use crate::{Deobfuscator, Detection, Result};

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
        let stamped = |attrs: &[CustomAttribute]| attrs.iter().any(is_confuser_marker);
        let marked = stamped(&module.module.get().custom_attributes)
            || module
                .assembly
                .as_ref()
                .is_some_and(|a| stamped(&a.get().custom_attributes));
        if marked {
            Detection::Certain
        } else {
            Detection::NotDetected
        }
    }

    fn deobfuscate(&self, module: &mut Module) -> Result<()> {
        // Control-flow unflattening per method; the generic engine cleanup in
        // `pipeline::deobfuscate` then removes the orphaned dispatchers and dead
        // state assignments. Constant/string decryption plug in here next.
        for method in module.all_methods() {
            method.edit_body(|body| {
                let mut blocks = Blocks::from_body(body);
                if control_flow::unflatten(&mut blocks) {
                    crate::engine::cflow::simplify(&mut blocks);
                    *body = blocks.to_body();
                }
            });
        }
        Ok(())
    }
}

/// Whether `attr` is ConfuserEx's `ConfusedByAttribute` marker.
fn is_confuser_marker(attr: &CustomAttribute) -> bool {
    attr.type_name().contains("ConfusedBy")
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
