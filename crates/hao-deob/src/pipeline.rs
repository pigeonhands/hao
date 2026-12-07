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
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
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
    deobfuscators: Vec<Registered>,
}

/// A deobfuscator in a [`Pipeline`], and whether it runs regardless of detection.
struct Registered {
    deobfuscator: Box<dyn Deobfuscator>,
    forced: bool,
}

impl Pipeline {
    /// An empty pipeline: [`run`](Self::run) applies only the protector-agnostic
    /// engine cleanup.
    pub fn new() -> Self {
        Self::default()
    }

    /// A pipeline preloaded with every [built-in](builtins) protector
    /// deobfuscator (currently [`ConfuserEx`](crate::ConfuserEx)), detection-gated.
    pub fn with_builtins() -> Self {
        builtins().into_iter().fold(Self::new(), Self::with_boxed)
    }

    /// Adds a deobfuscator that runs only if it [detects](Deobfuscator::detect)
    /// the module. For a built-in or your own [`Deobfuscator`]; chainable.
    pub fn with(self, deobfuscator: impl Deobfuscator + 'static) -> Self {
        self.register(deobfuscator, false)
    }

    /// Adds a deobfuscator that runs **regardless of detection** — for a sample
    /// whose marker was stripped, when you already know which protector produced
    /// it. The deobfuscator's own passes still only change what they recognize,
    /// so forcing a wrong one is typically a no-op rather than corruption.
    pub fn force(self, deobfuscator: impl Deobfuscator + 'static) -> Self {
        self.register(deobfuscator, true)
    }

    fn register(self, deobfuscator: impl Deobfuscator + 'static, forced: bool) -> Self {
        self.register_boxed(Box::new(deobfuscator), forced)
    }

    fn register_boxed(mut self, deobfuscator: Box<dyn Deobfuscator>, forced: bool) -> Self {
        self.deobfuscators.push(Registered {
            deobfuscator,
            forced,
        });
        self
    }

    /// Like [`with`](Self::with), for an already-boxed deobfuscator (e.g. from
    /// [`builtins`]). Detection-gated.
    pub fn with_boxed(self, deobfuscator: Box<dyn Deobfuscator>) -> Self {
        self.register_boxed(deobfuscator, false)
    }

    /// Like [`force`](Self::force), for an already-boxed deobfuscator. Runs
    /// regardless of detection.
    pub fn force_boxed(self, deobfuscator: Box<dyn Deobfuscator>) -> Self {
        self.register_boxed(deobfuscator, true)
    }

    /// The names of the deobfuscators in this pipeline, in order.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.deobfuscators.iter().map(|r| r.deobfuscator.name())
    }

    /// Runs the pipeline over `module`: each deobfuscator that detects the module
    /// (or was added with [`force`](Self::force)) runs in order, then
    /// protector-agnostic cleanup is applied to every method, and the cleaned
    /// module is returned.
    pub fn run(&self, mut module: Module) -> Result<Module> {
        for r in &self.deobfuscators {
            if r.forced || r.deobfuscator.detect(&module).is_detected() {
                r.deobfuscator.deobfuscate(&mut module)?;
            }
        }
        simplify_methods(&module);
        Ok(module)
    }
}

/// Every built-in protector deobfuscator, freshly boxed, in a stable order:
/// the full strategies first, then the identification-only
/// [recognizers](crate::protectors::catalog). Used by [`Pipeline::with_builtins`]
/// and by callers (e.g. the CLI) that select or force deobfuscators by
/// [`name`](Deobfuscator::name).
pub fn builtins() -> Vec<Box<dyn Deobfuscator>> {
    let mut all: Vec<Box<dyn Deobfuscator>> = vec![
        Box::new(crate::protectors::confuserex::ConfuserEx),
        Box::new(crate::protectors::haoobf::HaoObf),
    ];
    all.extend(crate::protectors::catalog::recognizers());
    all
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

    /// A deobfuscator that never detects, recording whether it was run.
    struct Spy(std::rc::Rc<std::cell::Cell<bool>>);
    impl Deobfuscator for Spy {
        fn name(&self) -> &str {
            "Spy"
        }
        fn detect(&self, _module: &Module) -> Detection {
            Detection::NotDetected
        }
        fn deobfuscate(&self, _module: &mut Module) -> Result<()> {
            self.0.set(true);
            Ok(())
        }
    }

    fn empty_module() -> Module {
        use hao::prelude::*;
        Module::new("Empty", ModuleKind::Dll, TargetRuntime::NetCore(9))
    }

    #[test]
    fn with_respects_detection() {
        let ran = std::rc::Rc::new(std::cell::Cell::new(false));
        Pipeline::new()
            .with(Spy(ran.clone()))
            .run(empty_module())
            .unwrap();
        assert!(
            !ran.get(),
            "detection-gated deobfuscator must not run when undetected"
        );
    }

    #[test]
    fn force_runs_past_detection() {
        let ran = std::rc::Rc::new(std::cell::Cell::new(false));
        Pipeline::new()
            .force(Spy(ran.clone()))
            .run(empty_module())
            .unwrap();
        assert!(
            ran.get(),
            "forced deobfuscator must run even when undetected"
        );
    }
}
