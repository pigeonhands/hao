//! The deobfuscation pipeline: the [`Deobfuscator`] trait, the detector
//! registry, and the [`deobfuscate`] entry point.
//!
//! This mirrors de4dot's `IDeobfuscator` lifecycle: each protector contributes a
//! [`Deobfuscator`] that first *detects* whether a module is its output and then
//! *deobfuscates* it. The entry point runs the matching strategy and then a
//! protector-agnostic control-flow cleanup over every method.

use hao::Module;

use crate::blocks::Blocks;
use crate::{cflow, Result};

/// A protector-specific deobfuscator (de4dot's `IDeobfuscator`).
pub trait Deobfuscator {
    /// A short human-readable name, e.g. `"ConfuserEx"`.
    fn name(&self) -> &str;

    /// Whether this deobfuscator recognizes `module` as its protector's output.
    fn detect(&self, module: &Module) -> bool;

    /// Applies protector-specific cleanup to `module` in place.
    fn deobfuscate(&self, module: &mut Module) -> Result<()>;
}

/// The registered protector deobfuscators, tried in order. More protectors are
/// added here as their strategies land.
fn deobfuscators() -> Vec<Box<dyn Deobfuscator>> {
    vec![Box::new(crate::confuserex::ConfuserEx)]
}

/// Deobfuscates `module`: detect its protector and run the matching strategy,
/// then apply protector-agnostic control-flow cleanup to every method, and
/// return the cleaned module.
pub fn deobfuscate(mut module: Module) -> Result<Module> {
    for d in deobfuscators() {
        if d.detect(&module) {
            d.deobfuscate(&mut module)?;
        }
    }
    simplify_methods(&module);
    Ok(module)
}

/// Runs the control-flow simplifier ([`cflow::simplify`]) over every method
/// body. A method is rewritten only when simplification actually changed it, so
/// methods we do not improve keep their exact original IL.
pub fn simplify_methods(module: &Module) {
    let resolver = crate::inline::PureMethodResolver;
    for method in module.all_methods() {
        method.edit_body(|body| {
            let mut blocks = Blocks::from_body(body);
            let mut changed = false;
            // Inlining exposes new constants for simplification, whose dead code
            // the cleanup then removes, which can expose more — so iterate.
            loop {
                let inlined = crate::inline::inline_calls(&mut blocks, &resolver);
                let simplified = cflow::simplify(&mut blocks);
                let cleaned = crate::cleanup::cleanup(&mut blocks);
                if inlined || simplified || cleaned {
                    changed = true;
                } else {
                    break;
                }
            }
            if changed {
                *body = blocks.to_body();
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // `Deobfuscator` must stay object-safe (used as `Box<dyn Deobfuscator>`),
    // and ConfuserEx must be registered.
    #[test]
    fn registry_includes_confuserex() {
        let registry = deobfuscators();
        assert!(registry.iter().any(|d| d.name() == "ConfuserEx"));
    }
}
