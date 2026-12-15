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
use crate::engine::{cflow, cleanup, inline, locals, mba};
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

/// Something that happens during a [`Pipeline::run_with`], reported to a
/// [`Progress`] sink — the deobfuscation counterpart of hao-obf's progress events.
///
/// Owned (no borrows) so it is `'static` and can be reflected and handed to a
/// consumer verbatim.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
pub enum ProgressEvent {
    /// The run is starting, with the number of deobfuscators that may run.
    Begin {
        /// How many deobfuscators are in the pipeline.
        deobfuscators: usize,
    },
    /// A deobfuscator recognized the module (even if it has no passes yet — this
    /// is how an identify-only recognizer surfaces its finding).
    Detected {
        /// The deobfuscator / protector name.
        name: String,
        /// How confident the detection was.
        confidence: Detection,
    },
    /// A deobfuscator is about to run.
    DeobfuscateBegin {
        /// The deobfuscator name.
        name: String,
    },
    /// The whole-assembly compressor/packer was undone, recovering the inner
    /// module. `layers` is how many nested packings were peeled (normally 1).
    AssemblyUnpacked {
        /// Number of loader-stub layers unpacked.
        layers: usize,
    },
    /// String/constant decryption folded this many decrypter calls back to literals.
    StringsDecrypted {
        /// Number of calls inlined to constants.
        count: usize,
    },
    /// Control-flow unflattening recovered this many methods.
    MethodsUnflattened {
        /// Number of methods whose dispatcher was removed.
        count: usize,
    },
    /// VM devirtualization restored the original CIL of this many methods.
    MethodsDevirtualized {
        /// Number of methods lifted out of the `HaoVm` interpreter.
        count: usize,
    },
    /// A deobfuscator has finished.
    DeobfuscateEnd {
        /// The deobfuscator name.
        name: String,
    },
    /// The run has finished.
    End,
}

/// A receiver of [`ProgressEvent`]s. Attach one to [`Pipeline::run_with`] to
/// observe a run; [`Pipeline::run`] is silent.
pub trait Progress {
    /// Called for each event, in order.
    fn event(&mut self, event: &ProgressEvent);
}

/// A [`Progress`] sink that ignores everything.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoProgress;

impl Progress for NoProgress {
    fn event(&mut self, _event: &ProgressEvent) {}
}

/// A [`Progress`] sink that calls a closure for each event.
impl<F: FnMut(&ProgressEvent)> Progress for F {
    fn event(&mut self, event: &ProgressEvent) {
        self(event)
    }
}

/// A protector-specific deobfuscator (de4dot's `IDeobfuscator`).
///
/// Implement this to teach the pipeline a new protector, then register it with
/// [`Pipeline::with`]:
///
/// ```no_run
/// use hao::Module;
/// use hao_deob::{Deobfuscator, Detection, Progress, Pipeline, Result};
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
///     fn deobfuscate(&self, module: &mut Module, progress: &mut dyn Progress) -> Result<()> {
///         // undo the protection on `module` in place, reporting via `progress`
///         let _ = (module, progress);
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

    /// Applies protector-specific cleanup to `module` in place, reporting what it
    /// did through `progress` (counts, messages). Pass [`NoProgress`] to ignore.
    fn deobfuscate(&self, module: &mut Module, progress: &mut dyn Progress) -> Result<()>;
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
    pub fn run(&self, module: Module) -> Result<Module> {
        self.run_with(module, &mut NoProgress)
    }

    /// Like [`run`](Self::run), reporting each detection and what each
    /// deobfuscator did to a [`Progress`] sink (counts of strings decrypted /
    /// methods unflattened). `progress` may be a closure
    /// `|e: &ProgressEvent| { .. }`.
    pub fn run_with(&self, mut module: Module, progress: &mut dyn Progress) -> Result<Module> {
        progress.event(&ProgressEvent::Begin {
            deobfuscators: self.deobfuscators.len(),
        });
        for r in &self.deobfuscators {
            let confidence = r.deobfuscator.detect(&module);
            if confidence.is_detected() {
                progress.event(&ProgressEvent::Detected {
                    name: r.deobfuscator.name().to_owned(),
                    confidence,
                });
            }
            if r.forced || confidence.is_detected() {
                let name = r.deobfuscator.name();
                progress.event(&ProgressEvent::DeobfuscateBegin {
                    name: name.to_owned(),
                });
                r.deobfuscator.deobfuscate(&mut module, progress)?;
                progress.event(&ProgressEvent::DeobfuscateEnd {
                    name: name.to_owned(),
                });
            }
        }
        simplify_methods(&module);
        progress.event(&ProgressEvent::End);
        Ok(module)
    }
}

/// Every built-in protector deobfuscator, freshly boxed, in a stable order:
/// the full strategies first, then the identification-only
/// [recognizers](crate::protectors::recognisers). Used by [`Pipeline::with_builtins`]
/// and by callers (e.g. the CLI) that select or force deobfuscators by
/// [`name`](Deobfuscator::name).
pub fn builtins() -> Vec<Box<dyn Deobfuscator>> {
    let mut all: Vec<Box<dyn Deobfuscator>> = vec![
        Box::new(crate::protectors::confuserex::ConfuserEx),
        Box::new(crate::protectors::haoobf::HaoObf),
        Box::new(crate::protectors::agile_net::AgileNet),
        Box::new(crate::protectors::babel::Babel),
    ];
    all.extend(crate::protectors::recognisers::recognizers());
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
                let demba = mba::simplify(&mut blocks);
                let simplified = cflow::simplify(&mut blocks);
                let cleaned = cleanup::cleanup(&mut blocks);
                if inlined || demba || simplified || cleaned {
                    changed = true;
                } else {
                    break;
                }
            }
            // After the value/control-flow fixpoint, prune the locals nothing
            // references any more (a flattened method's state register, inlined
            // scratch) and the residual `nop`s — de4dot's final tidy-up.
            if locals::prune_locals(&mut blocks) {
                changed = true;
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
        fn deobfuscate(&self, _module: &mut Module, _progress: &mut dyn Progress) -> Result<()> {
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
