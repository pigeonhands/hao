//! The deobfuscation pipeline: the [`Deobfuscator`] trait, the [`Detection`]
//! outcome, the [`Pipeline`] that selects which deobfuscators run, and the
//! [`deobfuscate`] convenience entry point.
//!
//! This mirrors de4dot's `IDeobfuscator` lifecycle: each protector contributes a
//! [`Deobfuscator`] that first *detects* whether a module is its output and then
//! *deobfuscates* it. A [`Pipeline`] runs each deobfuscator that detects the
//! module, then protector-agnostic cleanup over every method.
//!
//! ```no_run
//! use hao::Module;
//! use hao_deob::{ConfuserEx, Pipeline};
//!
//! let module = Module::from_path("Protected.dll")?;
//! // Pick exactly the deobfuscators you want:
//! let clean = Pipeline::new().with(ConfuserEx).run(module)?;
//! clean.write_to_path("Clean.dll")?;
//! # Ok::<(), hao_deob::Error>(())
//! ```

use hao::Module;

use crate::engine::blocks::Blocks;
use crate::engine::{cflow, cleanup, inline};
use crate::Result;

/// The outcome of a [`Deobfuscator::detect`] check: whether — and how
/// confidently — a deobfuscator claims a module as its protector's output.
///
/// Ordered from weakest to strongest, so that when several deobfuscators match,
/// the stronger claim can be preferred.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Detection {
    /// The module is not this protector's output.
    NotDetected,
    /// A weak, heuristic signal — e.g. a characteristic runtime type or code
    /// shape, when the definitive marker may have been stripped.
    Heuristic,
    /// A definitive marker, e.g. the protector's own stamp attribute.
    Certain,
}

impl Detection {
    /// Whether the module was recognized at all (anything but
    /// [`NotDetected`](Detection::NotDetected)).
    pub fn is_detected(self) -> bool {
        self != Detection::NotDetected
    }
}

/// A protector-specific deobfuscator (de4dot's `IDeobfuscator`).
///
/// Implement this to teach the pipeline a new protector, then register it with
/// [`Pipeline::with`]:
///
/// ```no_run
/// use hao::Module;
/// use hao_deob::{Deobfuscator, Detection, Pipeline, Result};
///
/// struct MyProtector;
///
/// impl Deobfuscator for MyProtector {
///     fn name(&self) -> &str {
///         "MyProtector"
///     }
///     fn detect(&self, module: &Module) -> Detection {
///         // recognize your protector's fingerprint
///         if module.assembly.is_some() {
///             Detection::Certain
///         } else {
///             Detection::NotDetected
///         }
///     }
///     fn deobfuscate(&self, module: &mut Module) -> Result<()> {
///         // undo the protection on `module` in place
///         let _ = module;
///         Ok(())
///     }
/// }
///
/// let module = Module::from_path("Protected.dll")?;
/// // Your deobfuscator alongside the built-ins:
/// let clean = Pipeline::with_builtins().with(MyProtector).run(module)?;
/// # let _ = clean;
/// # Ok::<(), hao_deob::Error>(())
/// ```
pub trait Deobfuscator {
    /// A short human-readable name, e.g. `"ConfuserEx"`.
    fn name(&self) -> &str;

    /// How confidently this deobfuscator recognizes `module` as its protector's
    /// output. The pipeline runs [`deobfuscate`](Self::deobfuscate) only when
    /// this is not [`Detection::NotDetected`].
    fn detect(&self, module: &Module) -> Detection;

    /// Applies protector-specific cleanup to `module` in place.
    fn deobfuscate(&self, module: &mut Module) -> Result<()>;
}

/// An ordered selection of [`Deobfuscator`]s to run against a module.
///
/// Build one with [`Pipeline::new`] (empty) or [`Pipeline::with_builtins`] (all
/// bundled protectors), chain [`with`](Pipeline::with) to include more — built-in
/// or your own — then [`run`](Pipeline::run) it.
#[derive(Default)]
pub struct Pipeline {
    deobfuscators: Vec<Box<dyn Deobfuscator>>,
}

impl Pipeline {
    /// An empty pipeline: [`run`](Self::run) applies only the protector-agnostic
    /// engine cleanup.
    pub fn new() -> Self {
        Self::default()
    }

    /// A pipeline preloaded with every built-in protector deobfuscator
    /// (currently [`ConfuserEx`](crate::ConfuserEx)).
    pub fn with_builtins() -> Self {
        Self::new().with(crate::protectors::confuserex::ConfuserEx)
    }

    /// Adds a deobfuscator — a built-in or your own [`Deobfuscator`] — and
    /// returns the pipeline, for chaining.
    pub fn with(mut self, deobfuscator: impl Deobfuscator + 'static) -> Self {
        self.deobfuscators.push(Box::new(deobfuscator));
        self
    }

    /// The names of the deobfuscators in this pipeline, in order.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.deobfuscators.iter().map(|d| d.name())
    }

    /// Runs the pipeline over `module`: each deobfuscator that detects the
    /// module runs in order, then protector-agnostic cleanup is applied to every
    /// method, and the cleaned module is returned.
    pub fn run(&self, mut module: Module) -> Result<Module> {
        for d in &self.deobfuscators {
            if d.detect(&module).is_detected() {
                d.deobfuscate(&mut module)?;
            }
        }
        simplify_methods(&module);
        Ok(module)
    }
}

/// Deobfuscates `module` with every built-in protector deobfuscator — shorthand
/// for [`Pipeline::with_builtins().run(module)`](Pipeline::run). Use a
/// [`Pipeline`] directly to choose which deobfuscators run or to add your own.
pub fn deobfuscate(module: Module) -> Result<Module> {
    Pipeline::with_builtins().run(module)
}

/// Runs the engine passes (inlining, control-flow simplification, cleanup) over
/// every method body, to a fixpoint. A method is rewritten only when something
/// actually changed, so methods we do not improve keep their exact original IL.
pub fn simplify_methods(module: &Module) {
    let resolver = inline::PureMethodResolver;
    for method in module.all_methods() {
        method.edit_body(|body| {
            let mut blocks = Blocks::from_body(body);
            let mut changed = false;
            // Inlining exposes new constants for simplification, whose dead code
            // the cleanup then removes, which can expose more — so iterate.
            loop {
                let inlined = inline::inline_calls(&mut blocks, &resolver);
                let simplified = cflow::simplify(&mut blocks);
                let cleaned = cleanup::cleanup(&mut blocks);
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

    #[test]
    fn builtins_include_confuserex() {
        assert!(Pipeline::with_builtins().names().any(|n| n == "ConfuserEx"));
    }

    #[test]
    fn selection_is_explicit() {
        assert_eq!(Pipeline::new().names().count(), 0);
        let picked = Pipeline::new().with(crate::protectors::confuserex::ConfuserEx);
        assert_eq!(picked.names().collect::<Vec<_>>(), ["ConfuserEx"]);
    }

    #[test]
    fn detection_orders_and_reports() {
        assert!(Detection::Certain > Detection::Heuristic);
        assert!(Detection::Heuristic > Detection::NotDetected);
        assert!(Detection::Heuristic.is_detected());
        assert!(!Detection::NotDetected.is_detected());
    }
}
