//! The deobfuscation pipeline: the [`Deobfuscator`] trait, the [`Detection`]
//! outcome, the [`Pipeline`] that selects which deobfuscators run, and the
//! [`deobfuscate`] convenience entry point.
//!
//! Each protector contributes a [`Deobfuscator`] that first *detects* whether a
//! module is its output and then *deobfuscates* it. A [`Pipeline`] runs each deobfuscator that detects the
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

use crate::deobfuscators::group::{default_block_leaves, round_limit_event};
use crate::deobfuscators::simplify::MethodSimplifier;
use crate::deobfuscators::Deobfuscator;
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
    /// VM devirtualization restored the original CIL of this many methods.
    MethodsDevirtualized {
        /// Number of methods lifted out of the `HaoVm` interpreter.
        count: usize,
    },
    /// An event outside this set, from a custom deobfuscator: what kind it is,
    /// what happened, and the value it carries (a count, a name, …).
    /// [`ProgressEvent::custom`] builds one.
    Custom {
        /// The event's kind, e.g. `"keys-recovered"`, for a consumer to match on.
        kind: String,
        /// A human-readable account of what happened.
        description: String,
        /// The event's payload.
        value: ProgressEventValue,
    },
    /// A deobfuscator has finished.
    DeobfuscateEnd {
        /// The deobfuscator name.
        name: String,
    },
    /// The run has finished.
    End,
}

impl ProgressEvent {
    /// A [`Custom`](ProgressEvent::Custom) event.
    pub fn custom(
        kind: impl Into<String>,
        description: impl Into<String>,
        value: impl Into<ProgressEventValue>,
    ) -> Self {
        ProgressEvent::Custom {
            kind: kind.into(),
            description: description.into(),
            value: value.into(),
        }
    }
}

/// The payload of a [`ProgressEvent::Custom`].
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
pub enum ProgressEventValue {
    /// No payload.
    None,
    /// A flag.
    Bool(bool),
    /// An integer, such as a count.
    Int(i64),
    /// A floating-point number, such as a ratio.
    Float(f64),
    /// Text, such as a recovered name or key.
    String(String),
}

impl std::fmt::Display for ProgressEventValue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ProgressEventValue::None => Ok(()),
            ProgressEventValue::Bool(v) => write!(f, "{v}"),
            ProgressEventValue::Int(v) => write!(f, "{v}"),
            ProgressEventValue::Float(v) => write!(f, "{v}"),
            ProgressEventValue::String(v) => f.write_str(v),
        }
    }
}

impl From<()> for ProgressEventValue {
    fn from((): ()) -> Self {
        ProgressEventValue::None
    }
}

impl From<bool> for ProgressEventValue {
    fn from(v: bool) -> Self {
        ProgressEventValue::Bool(v)
    }
}

macro_rules! int_value {
    ($($t:ty),*) => {$(
        impl From<$t> for ProgressEventValue {
            fn from(v: $t) -> Self {
                ProgressEventValue::Int(v as i64)
            }
        }
    )*};
}
int_value!(i8, i16, i32, i64, u8, u16, u32, usize);

impl From<f64> for ProgressEventValue {
    fn from(v: f64) -> Self {
        ProgressEventValue::Float(v)
    }
}

impl From<String> for ProgressEventValue {
    fn from(v: String) -> Self {
        ProgressEventValue::String(v)
    }
}

impl From<&str> for ProgressEventValue {
    fn from(v: &str) -> Self {
        ProgressEventValue::String(v.to_owned())
    }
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

/// An ordered selection of [`Deobfuscator`]s to run against a module, plus the
/// re-run ceiling.
///
/// Build one with [`Pipeline::new`] (no deobfuscators) or
/// [`Pipeline::with_builtins`] (all bundled protectors), chain
/// [`with`](Pipeline::with) to include more — built-in or your own — then
/// [`run`](Pipeline::run) it. Each round runs every detected deobfuscator, then
/// the protector-agnostic block cleanup
/// ([`simplify_methods`](crate::simplify_methods)) over every method, so a clean
/// or undetected module is still tidied.
pub struct Pipeline {
    deobfuscators: Vec<Registered>,
    /// The ceiling on pipeline re-runs (see [`max_rounds`](Pipeline::max_rounds)).
    max_rounds: u32,
    /// Whether each round ends with the protector-agnostic block cleanup (see
    /// [`cleanup`](Pipeline::cleanup)).
    cleanup: bool,
}

/// The default pipeline re-run ceiling: enough rounds for one deobfuscator's
/// output to unlock another's, while a hostile/oscillating input still halts.
const DEFAULT_MAX_ROUNDS: u32 = 8;

impl Default for Pipeline {
    fn default() -> Self {
        Self {
            deobfuscators: Vec::new(),
            max_rounds: DEFAULT_MAX_ROUNDS,
            cleanup: true,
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

    /// Sets the pipeline re-run ceiling (default `DEFAULT_MAX_ROUNDS`). The
    /// pipeline re-runs the whole detect→deobfuscate→cleanup sequence until a
    /// full round changes nothing, bounded by this many rounds so a hostile or
    /// oscillating input cannot loop forever. `0` is treated as `1`.
    pub fn max_rounds(mut self, rounds: u32) -> Self {
        self.max_rounds = rounds.max(1);
        self
    }

    /// Whether each round ends with the protector-agnostic block cleanup
    /// ([`simplify_methods`](crate::simplify_methods): constant folding, branch
    /// and dispatcher simplification, dead-code and local pruning) over every
    /// method, protected or not. On by default; turn it off to change only what
    /// the selected deobfuscators touch (they still run their own cleanup).
    pub fn cleanup(mut self, enabled: bool) -> Self {
        self.cleanup = enabled;
        self
    }

    /// Runs the pipeline over `module`: each deobfuscator that detects the module
    /// (or was added with [`force`](Self::force)) runs in order, then
    /// protector-agnostic cleanup is applied to every method, and the cleaned
    /// module is returned.
    pub fn run(&mut self, module: Module) -> Result<Module> {
        self.run_with(module, &mut NoProgress)
    }

    /// Like [`run`](Self::run), reporting each detection and what each
    /// deobfuscator did to a [`Progress`] sink (counts of strings decrypted /
    /// methods unflattened). `progress` may be a closure
    /// `|e: &ProgressEvent| { .. }`.
    ///
    /// The detect→deobfuscate→cleanup sequence repeats until a full round
    /// changes nothing, so one deobfuscator's work can unlock another's: a
    /// deobfuscator runs again in the next round unless it left the module
    /// alone and nothing has changed it since. The rounds are bounded by
    /// [`max_rounds`](Self::max_rounds) and each deobfuscator by its
    /// [`max_runs`](Deobfuscator::max_runs), so a hostile or oscillating input
    /// cannot loop forever. A deobfuscator's detection is reported once, the
    /// first time it recognizes the module.
    pub fn run_with(&mut self, mut module: Module, progress: &mut dyn Progress) -> Result<Module> {
        progress.event(&ProgressEvent::Begin {
            deobfuscators: self.deobfuscators.len(),
        });
        let count = self.deobfuscators.len();
        let mut runs = vec![0u32; count];
        let mut announced = vec![false; count];
        // Counts the changes made to the module, and remembers the count at
        // which each deobfuscator last found nothing to do: one that left the
        // module as it is now alone would leave it alone again.
        let mut module_version = 0u64;
        let mut finished_at: Vec<Option<u64>> = vec![None; count];
        let mut round = 0u32;
        let cleanup_leaves = default_block_leaves();
        let mut simplifier = MethodSimplifier::default();
        loop {
            let mut changed = false;
            for (index, r) in self.deobfuscators.iter_mut().enumerate() {
                if runs[index] >= r.deobfuscator.max_runs()
                    || finished_at[index] == Some(module_version)
                {
                    continue;
                }
                let confidence = r.deobfuscator.detect(&module);
                if confidence.is_detected() && !announced[index] {
                    announced[index] = true;
                    progress.event(&ProgressEvent::Detected {
                        name: r.deobfuscator.name().to_owned(),
                        confidence,
                    });
                }
                if r.forced || confidence.is_detected() {
                    let name = r.deobfuscator.name().to_owned();
                    progress.event(&ProgressEvent::DeobfuscateBegin { name: name.clone() });
                    let did = r.deobfuscator.deobfuscate(&mut module, progress)?;
                    // Whatever it reports: a strategy may tidy up without asking
                    // for another round.
                    simplifier.module_changed();
                    progress.event(&ProgressEvent::DeobfuscateEnd { name });
                    runs[index] += 1;
                    if did {
                        module_version += 1;
                        changed = true;
                        // It may find more in what it just produced.
                        finished_at[index] = None;
                    } else {
                        finished_at[index] = Some(module_version);
                    }
                }
            }
            if self.cleanup && simplifier.run(&module, &cleanup_leaves, progress) {
                module_version += 1;
                changed = true;
            }
            round += 1;
            if !changed {
                break;
            }
            if round >= self.max_rounds {
                if self.max_rounds > 1 {
                    progress.event(&round_limit_event(
                        format!("pipeline: still changing after {} rounds", self.max_rounds),
                        "pipeline".to_owned(),
                    ));
                }
                break;
            }
        }
        progress.event(&ProgressEvent::End);
        Ok(module)
    }
}

/// Every built-in protector deobfuscator, freshly boxed, in a stable order:
/// the full strategies first, then the identification-only
/// [recognizers](crate::deobfuscators::protectors::recognisers). Used by
/// [`Pipeline::with_builtins`] and by callers (e.g. the CLI) that select or force
/// deobfuscators by [`name`](Deobfuscator::name).
pub fn builtins() -> Vec<Box<dyn Deobfuscator>> {
    use crate::deobfuscators::{generic::VmDevirt, protectors};
    let mut all: Vec<Box<dyn Deobfuscator>> = vec![
        Box::new(protectors::confuserex::ConfuserEx),
        Box::new(protectors::haoobf::HaoObf),
        Box::new(protectors::agile_net::AgileNet),
        Box::new(protectors::babel::Babel),
        // Producer-agnostic: structurally recognizes and removes any VM-shaped
        // interpreter, so a virtualized module is devirtualized even with no
        // protector marker. Ordered after the protectors so an earlier-round
        // unpack can expose a packed VM first.
        Box::new(VmDevirt),
    ];
    all.extend(protectors::recognisers::recognizers());
    all
}

/// Deobfuscates `module` with every built-in protector deobfuscator — shorthand
/// for [`Pipeline::with_builtins().run(module)`](Pipeline::run). Use a
/// [`Pipeline`] directly to choose which deobfuscators run or to add your own.
pub fn deobfuscate(module: Module) -> Result<Module> {
    Pipeline::with_builtins().run(module)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A module whose one method computes `1 + 2`, which cleanup folds to `3`.
    fn module_with_foldable_arithmetic() -> Module {
        use hao::dotnet::il::{Emitter, OpCode};
        use hao::prelude::*;
        let mut module = Module::new("App", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let program = module.add_static_class("App", "P").unwrap();
        program.add_method(
            Method::public_static("M", MethodSig::new_static(TypeSig::INT32, vec![])).with_body(
                Emitter::build(|e| {
                    e.ldc_i4(1).ldc_i4(2).op(OpCode::Add).ret();
                }),
            ),
        );
        module
    }

    fn has_add(module: &Module) -> bool {
        module.all_methods().iter().any(|m| {
            m.get().body.as_ref().is_some_and(|b| {
                b.instructions
                    .iter()
                    .any(|i| i.opcode == hao::dotnet::il::OpCode::Add)
            })
        })
    }

    #[test]
    fn cleanup_runs_by_default_and_can_be_turned_off() {
        let cleaned = Pipeline::new()
            .run(module_with_foldable_arithmetic())
            .unwrap();
        assert!(!has_add(&cleaned), "cleanup folds 1 + 2");
        let untouched = Pipeline::new()
            .cleanup(false)
            .run(module_with_foldable_arithmetic())
            .unwrap();
        assert!(has_add(&untouched), "no cleanup, no folding");
    }

    #[test]
    fn builtins_include_confuserex() {
        assert!(Pipeline::with_builtins().names().any(|n| n == "ConfuserEx"));
    }

    #[test]
    fn selection_is_explicit() {
        assert_eq!(Pipeline::new().names().count(), 0);
        let picked = Pipeline::new().with(crate::deobfuscators::protectors::confuserex::ConfuserEx);
        assert_eq!(picked.names().collect::<Vec<_>>(), ["ConfuserEx"]);
    }

    #[test]
    fn default_block_cleanup_in_order() {
        // The pipeline's per-round cleanup is the default block-leaf set; the
        // leaves run in a fixed order.
        use crate::deobfuscators::group::default_block_leaves;
        assert_eq!(
            default_block_leaves()
                .iter()
                .map(|p| p.name())
                .collect::<Vec<_>>(),
            [
                "inline",
                "mba",
                "unflatten",
                "cflow",
                "cleanup",
                "prune-locals"
            ]
        );
    }

    #[test]
    fn block_leaves_dispatch_to_the_engine() {
        use crate::deobfuscators::generic::{Cflow, Cleanup};
        use crate::engine::blocks::Blocks;
        use hao::dotnet::il::{Emitter, OpCode, Operand};

        // ldc 20; ldc 22; add; ret  — the Cleanup leaf folds it; Cflow does not
        // touch straight-line arithmetic, proving the leaves dispatch distinctly.
        let body = Emitter::build(|e| {
            e.ldc_i4(20);
            e.ldc_i4(22);
            e.op(OpCode::Add);
            e.ret();
        });

        let mut folded = Blocks::from_body(&body).unwrap();
        assert!(
            Cleanup.deobfuscate_block(&mut folded),
            "cleanup folds the constant add"
        );
        assert!(folded
            .to_body()
            .instructions
            .iter()
            .any(|i| i.operand == Operand::Int32(42)));

        let mut untouched = Blocks::from_body(&body).unwrap();
        assert!(
            !Cflow.deobfuscate_block(&mut untouched),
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
        fn deobfuscate(
            &mut self,
            _module: &mut Module,
            _progress: &mut dyn Progress,
        ) -> Result<bool> {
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
        fn deobfuscate(
            &mut self,
            _module: &mut Module,
            _progress: &mut dyn Progress,
        ) -> Result<bool> {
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
    fn max_runs_caps_one_deobfuscator() {
        // It always reports a change, but may run only once.
        let runs = std::rc::Rc::new(std::cell::Cell::new(0));
        Pipeline::new()
            .with(Counter {
                runs: runs.clone(),
                changed_runs: u32::MAX,
                max_runs: 1,
            })
            .run(empty_module())
            .unwrap();
        assert_eq!(runs.get(), 1);
    }

    #[test]
    fn a_settled_deobfuscator_runs_again_when_another_changes_the_module() {
        // `first` never changes anything; `second` does, twice. `first` runs
        // in round 1, then once after each of `second`'s changes.
        let first = std::rc::Rc::new(std::cell::Cell::new(0));
        let second = std::rc::Rc::new(std::cell::Cell::new(0));
        Pipeline::new()
            .with(Counter {
                runs: first.clone(),
                changed_runs: 0,
                max_runs: u32::MAX,
            })
            .with(Counter {
                runs: second.clone(),
                changed_runs: 2,
                max_runs: u32::MAX,
            })
            .run(empty_module())
            .unwrap();
        assert_eq!(second.get(), 3, "two changes, then one run that settles");
        assert_eq!(first.get(), 3, "round 1, then once per change after it");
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
