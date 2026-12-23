//! The Babel.NET deobfuscator.
//!
//! Babel's V1 string decrypter is a self-contained `string Decrypt(string, int)`
//! that XORs each char of its argument with the key (`c ^ k`) — a pure function of
//! its two literal arguments — so hao reverses it by *executing* the decrypter
//! through the shared [`generic_engine`]. The later V2/V2_16 forms read their key from
//! an embedded resource, which the engine serves from the module
//! ([`ModuleResources`](crate::engine::module_host::ModuleResources)), so they fold
//! the same way.

use crate::deobfuscators::group::generic_engine;
use crate::detect;
use crate::prelude::*;

/// Deobfuscator for assemblies protected with Babel.NET.
pub struct Babel;

impl Deobfuscator for Babel {
    fn name(&self) -> &str {
        "Babel"
    }

    fn detect(&self, module: &Module) -> Detection {
        // Babel injects a `BabelAttribute` / `BabelObfuscatorAttribute` marker type.
        if detect::has_type_named(module, "BabelAttribute")
            || detect::has_type_named(module, "BabelObfuscatorAttribute")
        {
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
        // Executes the string decrypter over its literal arguments, reading a
        // resource-keyed form's key from the module.
        generic_engine().deobfuscate_with_options(module, options, progress)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hao::prelude::well_known::SystemType;
    use hao::prelude::*;

    fn bare_module() -> Module {
        Module::new("App", ModuleKind::Dll, TargetRuntime::NetCore(9))
    }

    /// Adds a `BabelAttribute` marker type (not applied anywhere — detection keys
    /// on the type's presence).
    fn add_marker(module: &mut Module) {
        let object = module.corlib_type(SystemType::Object).unwrap();
        module.add_type(TypeDef::new(
            TypeAttributes::Public,
            "",
            "BabelAttribute",
            Some(object),
        ));
    }

    #[test]
    fn detects_marker() {
        let mut module = bare_module();
        add_marker(&mut module);
        assert_eq!(Babel.detect(&module), Detection::Certain);
    }

    #[test]
    fn ignores_clean_module() {
        assert_eq!(Babel.detect(&bare_module()), Detection::NotDetected);
    }
}
