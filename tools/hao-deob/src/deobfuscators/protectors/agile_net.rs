//! The Agile.NET (CliSecure) deobfuscator.
//!
//! Agile.NET encrypts strings with a self-contained static `string Decrypt(string)`
//! — a repeating-key XOR whose key is either a `byte[]` baked into the PE (read
//! from a static field the type's `.cctor` fills) or the single byte `0xFF` for
//! the older form. Either way the decrypter is a pure function of its argument
//! plus static state the cctor sets up, so hao reverses it by *executing* that
//! decrypter through the shared [`generic_engine`] — no cipher is reimplemented.

use crate::deobfuscators::group::generic_engine;
use crate::detect;
use crate::prelude::*;

/// Deobfuscator for assemblies protected with Agile.NET / CliSecure.
pub struct AgileNet;

impl Deobfuscator for AgileNet {
    fn name(&self) -> &str {
        "Agile.NET"
    }

    fn detect(&self, module: &Module) -> Detection {
        // SecureTeam's marker attribute, covering both the CliSecure and
        // Agile.NET names (`ObfuscatedByCliSecure` / `ObfuscatedByAgileDotNet`).
        if detect::marker_attribute_contains(module, "SecureTeam.Attributes.ObfuscatedBy") {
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
        // The generic engine's constant fold runs the type initializers
        // (populating any key array) then executes the string decrypter over its
        // literal arguments.
        generic_engine().deobfuscate_with_options(module, options, progress)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hao::dotnet::entries::{CustomAttribute, CustomAttributeCtor};
    use hao::prelude::well_known::SystemType;
    use hao::prelude::*;

    fn bare_module() -> Module {
        Module::new("App", ModuleKind::Dll, TargetRuntime::NetCore(9))
    }

    /// Stamps a `SecureTeam.Attributes.ObfuscatedByCliSecureAttribute` on the
    /// assembly, as Agile.NET does.
    fn stamp_marker(module: &mut Module) {
        let object = module.corlib_type(SystemType::Object).unwrap();
        let attr = module.add_type(TypeDef::new(
            TypeAttributes::Public,
            "SecureTeam.Attributes",
            "ObfuscatedByCliSecureAttribute",
            Some(object),
        ));
        let ctor = attr.add_method(Method::new_ctor(vec![]));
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
        assert_eq!(AgileNet.detect(&module), Detection::Certain);
    }

    #[test]
    fn ignores_clean_module() {
        assert_eq!(AgileNet.detect(&bare_module()), Detection::NotDetected);
    }
}
