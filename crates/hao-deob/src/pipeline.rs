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
use crate::engine::pass::{engine_passes, Pass};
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
///     fn deobfuscate(&self, module: &mut Module, progress: &mut dyn Progress) -> Result<bool> {
///         // undo the protection on `module` in place, reporting via `progress`;
///         // return whether anything changed (drives the pipeline re-run).
///         let _ = (module, progress);
///         Ok(false)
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
    /// Returns whether it changed anything — the signal the pipeline uses to
    /// decide whether another re-run round could make further progress.
    fn deobfuscate(&self, module: &mut Module, progress: &mut dyn Progress) -> Result<bool>;

    /// How many times the pipeline may re-run this deobfuscator (default `1`).
    /// Raise it for a protector whose own output it can further reduce on a
    /// second pass; the pipeline's [`max_rounds`](Pipeline::max_rounds) ceiling
    /// still bounds the total work on a hostile or oscillating input.
    fn max_runs(&self) -> u32 {
        1
    }
}

/// An ordered selection of [`Deobfuscator`]s to run against a module, the
/// engine [`Pass`]es the generic cleanup applies, and the re-run ceiling.
///
/// Build one with [`Pipeline::new`] (no deobfuscators) or
/// [`Pipeline::with_builtins`] (all bundled protectors), chain
/// [`with`](Pipeline::with) to include more — built-in or your own — then
/// [`run`](Pipeline::run) it. The engine passes default to
/// [`engine_passes`]; [`with_pass`](Pipeline::with_pass)/
/// [`without_pass`](Pipeline::without_pass)/[`only_passes`](Pipeline::only_passes)
/// customize them.
pub struct Pipeline {
    deobfuscators: Vec<Registered>,
    /// The engine passes applied as the generic per-method cleanup, in order.
    passes: Vec<Box<dyn Pass>>,
    /// The ceiling on pipeline re-runs (see [`max_rounds`](Pipeline::max_rounds)).
    max_rounds: u32,
}

/// The default pipeline re-run ceiling: enough rounds for one deobfuscator's
/// output to unlock another's, while a hostile/oscillating input still halts.
const DEFAULT_MAX_ROUNDS: u32 = 8;

impl Default for Pipeline {
    fn default() -> Self {
        Self {
            deobfuscators: Vec::new(),
            passes: engine_passes(),
            max_rounds: DEFAULT_MAX_ROUNDS,
        }
    }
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

    /// Appends an engine [`Pass`] to the generic cleanup, after the current set.
    pub fn with_pass(mut self, pass: impl Pass + 'static) -> Self {
        self.passes.push(Box::new(pass));
        self
    }

    /// Removes every engine pass whose [`name`](Pass::name) equals `name`.
    /// Unknown names are a no-op. Chainable, e.g. to drop a pass you don't want.
    pub fn without_pass(mut self, name: &str) -> Self {
        self.passes.retain(|p| p.name() != name);
        self
    }

    /// Replaces the engine passes with exactly `passes`, in the given order —
    /// for running a specific subset (the fixpoint loop still applies to the
    /// ones whose [`in_fixpoint`](Pass::in_fixpoint) is set).
    pub fn only_passes(mut self, passes: Vec<Box<dyn Pass>>) -> Self {
        self.passes = passes;
        self
    }

    /// The names of the engine passes in this pipeline, in run order.
    pub fn pass_names(&self) -> impl Iterator<Item = &str> {
        self.passes.iter().map(|p| p.name())
    }

    /// Sets the pipeline re-run ceiling (default [`DEFAULT_MAX_ROUNDS`]). The
    /// pipeline re-runs the whole detect→deobfuscate→cleanup sequence until a
    /// full round changes nothing, bounded by this many rounds so a hostile or
    /// oscillating input cannot loop forever. `0` is treated as `1`.
    pub fn max_rounds(mut self, rounds: u32) -> Self {
        self.max_rounds = rounds.max(1);
        self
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
    ///
    /// The whole detect→deobfuscate→cleanup sequence repeats until a full round
    /// changes nothing (so one deobfuscator's work can unlock another's),
    /// bounded by [`max_rounds`](Self::max_rounds) and by each deobfuscator's
    /// [`max_runs`](Deobfuscator::max_runs) so a hostile or oscillating input
    /// cannot loop forever.
    pub fn run_with(&self, mut module: Module, progress: &mut dyn Progress) -> Result<Module> {
        progress.event(&ProgressEvent::Begin {
            deobfuscators: self.deobfuscators.len(),
        });
        let mut runs = vec![0u32; self.deobfuscators.len()];
        let mut round = 0u32;
        loop {
            let mut changed = false;
            for (r, count) in self.deobfuscators.iter().zip(runs.iter_mut()) {
                if *count >= r.deobfuscator.max_runs() {
                    continue;
                }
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
                    let did = r.deobfuscator.deobfuscate(&mut module, progress)?;
                    progress.event(&ProgressEvent::DeobfuscateEnd {
                        name: name.to_owned(),
                    });
                    *count += 1;
                    changed |= did;
                }
            }
            changed |= simplify_methods_with(&module, &self.passes);
            round += 1;
            if !changed || round >= self.max_rounds {
                break;
            }
        }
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

/// Runs the default engine passes ([`engine_passes`]) over every method body to
/// a fixpoint; returns whether any method changed. A method is rewritten only
/// when something actually changed, so methods we do not improve keep their
/// exact original IL. This is the full default set — the protector strategies
/// call it directly; [`Pipeline`] uses its own (possibly subset) passes via
/// [`simplify_methods_with`].
pub fn simplify_methods(module: &Module) -> bool {
    simplify_methods_with(module, &engine_passes())
}

/// Like [`simplify_methods`], but with a caller-chosen, ordered set of
/// [`Pass`]es. The passes whose [`in_fixpoint`](Pass::in_fixpoint) is set
/// iterate together until none changes anything (inlining exposes new constants
/// the MBA and control-flow passes fold, whose dead code the cleanup removes,
/// which can expose more); the remaining finalizing passes then run once.
/// Returns whether any method changed.
pub fn simplify_methods_with(module: &Module, passes: &[Box<dyn Pass>]) -> bool {
    let mut any = false;
    for method in module.all_methods() {
        let changed = method
            .edit_body(|body| {
                let mut blocks = Blocks::from_body(body);
                let mut changed = false;
                loop {
                    let mut round = false;
                    for pass in passes.iter().filter(|p| p.in_fixpoint()) {
                        round |= pass.run(&mut blocks);
                    }
                    if round {
                        changed = true;
                    } else {
                        break;
                    }
                }
                // After the value/control-flow fixpoint, the finalizing passes
                // (local pruning, residual-`nop` removal) run once — they must
                // see the final set of referenced locals.
                for pass in passes.iter().filter(|p| !p.in_fixpoint()) {
                    changed |= pass.run(&mut blocks);
                }
                if changed {
                    *body = blocks.to_body();
                }
                changed
            })
            .unwrap_or(false);
        any |= changed;
    }
    any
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
    fn default_engine_passes_in_order() {
        assert_eq!(
            Pipeline::new().pass_names().collect::<Vec<_>>(),
            ["inline", "mba", "cflow", "cleanup", "prune-locals"]
        );
    }

    #[test]
    fn passes_are_selectable() {
        use crate::engine::pass::{Cflow, Cleanup};

        // Drop one by name.
        let dropped = Pipeline::new().without_pass("mba");
        assert!(!dropped.pass_names().any(|n| n == "mba"));
        assert!(dropped.pass_names().any(|n| n == "cflow"));

        // Replace with an explicit subset, then append one.
        let subset = Pipeline::new()
            .only_passes(vec![Box::new(Cleanup)])
            .with_pass(Cflow);
        assert_eq!(
            subset.pass_names().collect::<Vec<_>>(),
            ["cleanup", "cflow"]
        );

        // `without_pass` on an unknown name is a no-op.
        assert_eq!(Pipeline::new().without_pass("nope").pass_names().count(), 5);
    }

    #[test]
    fn cleanup_pass_dispatches_to_the_engine() {
        use crate::engine::pass::{Cflow, Cleanup, Pass};
        use hao::dotnet::il::{Emitter, OpCode, Operand};

        // ldc 20; ldc 22; add; ret  — the Cleanup pass folds it; Cflow does not
        // touch straight-line arithmetic, proving the wrappers dispatch distinctly.
        let body = Emitter::build(|e| {
            e.ldc_i4(20);
            e.ldc_i4(22);
            e.op(OpCode::Add);
            e.ret();
        });

        let mut folded = Blocks::from_body(&body);
        assert!(Cleanup.run(&mut folded), "cleanup folds the constant add");
        assert!(folded
            .to_body()
            .instructions
            .iter()
            .any(|i| i.operand == Operand::Int32(42)));

        let mut untouched = Blocks::from_body(&body);
        assert!(
            !Cflow.run(&mut untouched),
            "cflow leaves straight-line arithmetic alone"
        );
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
        fn deobfuscate(&self, _module: &mut Module, _progress: &mut dyn Progress) -> Result<bool> {
            self.0.set(true);
            Ok(false)
        }
    }

    /// Always detects; counts its runs and reports "changed" for its first
    /// `changed_runs` invocations, then settles. Used to exercise the re-run loop.
    struct Counter {
        runs: std::rc::Rc<std::cell::Cell<u32>>,
        changed_runs: u32,
        max_runs: u32,
    }
    impl Deobfuscator for Counter {
        fn name(&self) -> &str {
            "Counter"
        }
        fn detect(&self, _module: &Module) -> Detection {
            Detection::Certain
        }
        fn deobfuscate(&self, _module: &mut Module, _progress: &mut dyn Progress) -> Result<bool> {
            let n = self.runs.get() + 1;
            self.runs.set(n);
            Ok(n <= self.changed_runs)
        }
        fn max_runs(&self) -> u32 {
            self.max_runs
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

    #[test]
    fn default_max_runs_is_one() {
        // changed_runs huge (always reports changed), but default max_runs=1 →
        // it runs exactly once, in the first round.
        let runs = std::rc::Rc::new(std::cell::Cell::new(0));
        Pipeline::new()
            .with(Counter {
                runs: runs.clone(),
                changed_runs: u32::MAX,
                max_runs: 1,
            })
            .run(empty_module())
            .unwrap();
        assert_eq!(
            runs.get(),
            1,
            "default max_runs=1 runs the deobfuscator once"
        );
    }

    #[test]
    fn rerun_stops_once_settled() {
        // Reports "changed" for 2 runs, then settles; max_runs is generous.
        // The loop should stop the round it changes nothing: 2 changed + 1 that
        // reports no change = 3 runs, well under the default 8-round ceiling.
        let runs = std::rc::Rc::new(std::cell::Cell::new(0));
        Pipeline::new()
            .with(Counter {
                runs: runs.clone(),
                changed_runs: 2,
                max_runs: 10,
            })
            .run(empty_module())
            .unwrap();
        assert_eq!(
            runs.get(),
            3,
            "re-run settles after the first no-change round"
        );
    }

    #[test]
    fn rerun_is_capped_on_a_non_settling_input() {
        // Never settles (always reports changed) and never exhausts max_runs;
        // only the pipeline's max_rounds cap stops it — proving it halts.
        let runs = std::rc::Rc::new(std::cell::Cell::new(0));
        Pipeline::new()
            .max_rounds(3)
            .with(Counter {
                runs: runs.clone(),
                changed_runs: u32::MAX,
                max_runs: u32::MAX,
            })
            .run(empty_module())
            .unwrap();
        assert_eq!(runs.get(), 3, "max_rounds caps a non-settling input");
    }
}
