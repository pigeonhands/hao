//! The deobfuscation pipeline: the [`Deobfuscator`] trait, the [`Detection`]
//! outcome, the [`Pipeline`] that selects which deobfuscators run, and the
//! [`deobfuscate`] convenience entry point.
//!
//! Each protector contributes a [`Deobfuscator`] that first *detects* whether a
//! module is its output and then *deobfuscates* it. A [`Pipeline`] runs each
//! deobfuscator that detects the module, then a protector-agnostic cleanup of
//! every method, round after round until nothing changes.
//!
//! ```no_run
//! use hao::Module;
//! use hao_deob::{ConfuserEx, Pipeline};
//!
//! fn main() -> Result<(), hao_deob::Error> {
//!     let module = Module::from_path("Protected.dll")?;
//!     // Pick exactly the deobfuscators you want:
//!     let clean = Pipeline::new().with(ConfuserEx).run(module)?;
//!     clean.write_to_path("Clean.dll")?;
//!     Ok(())
//! }
//! ```

use hao::Module;

use crate::deobfuscators::group::{default_block_leaves, round_limit_event, DEFAULT_MAX_ROUNDS};
use crate::deobfuscators::simplify::MethodSimplifier;
use crate::deobfuscators::{Deobfuscator, RunOptions};
use crate::engine::debug_info::DebugInfoSnapshot;
use crate::{Error, Result};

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
        /// Number of methods lifted out of the interpreter.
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
    /// See [`keep_debug_info`](Pipeline::keep_debug_info).
    keep_debug_info: bool,
    /// The limits handed to every deobfuscator.
    options: RunOptions,
}

impl Default for Pipeline {
    fn default() -> Self {
        Self {
            deobfuscators: Vec::new(),
            max_rounds: DEFAULT_MAX_ROUNDS,
            cleanup: true,
            keep_debug_info: false,
            options: RunOptions::default(),
        }
    }
}

/// A deobfuscator in a [`Pipeline`], and whether it runs regardless of detection.
struct Registered {
    deobfuscator: Box<dyn Deobfuscator>,
    forced: bool,
}

/// One deobfuscator's claim on a module, from [`Pipeline::detect`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
#[non_exhaustive]
pub struct DetectionResult {
    /// The [name](Deobfuscator::name) of the deobfuscator.
    pub name: String,
    /// How confident its detection is.
    pub confidence: Detection,
}

/// What a [`Pipeline::run_reporting`] did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
#[non_exhaustive]
pub struct PipelineReport {
    /// How many rounds ran.
    pub rounds: u32,
    /// Whether the run stopped at [`max_rounds`](Pipeline::max_rounds) with
    /// the module still changing.
    pub hit_round_limit: bool,
    /// The names of the deobfuscators that ran, in the order each first did.
    pub ran: Vec<String>,
}

/// The result of a [`Pipeline::run_reporting`]: the module as the run left
/// it, whether or not the run completed.
#[non_exhaustive]
pub struct PipelineOutcome {
    /// The module. After an [`error`](Self::error) it holds the work of
    /// every deobfuscator that finished, and whatever the failing one did
    /// before it gave up.
    pub module: Module,
    /// What ran.
    pub report: PipelineReport,
    /// The error that stopped the run, if one did.
    pub error: Option<Error>,
}

impl PipelineOutcome {
    /// The module if the run completed, else the error that stopped it.
    pub fn into_result(self) -> Result<Module> {
        match self.error {
            Some(error) => Err(error),
            None => Ok(self.module),
        }
    }
}

impl Pipeline {
    /// An empty pipeline: [`run`](Self::run) applies only the protector-agnostic
    /// engine cleanup.
    pub fn new() -> Self {
        Self::default()
    }

    /// A pipeline preloaded with every [built-in](builtins) deobfuscator,
    /// detection-gated.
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

    /// Sets the pipeline re-run ceiling (default
    /// [`DEFAULT_MAX_ROUNDS`]). The pipeline
    /// re-runs the whole detect→deobfuscate→cleanup sequence until a full
    /// round changes nothing, bounded by this many rounds so a hostile or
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

    /// Whether a method that had debug info (sequence points, local names)
    /// before the run has it after. Off by default: a rewritten method loses
    /// its debug info, since the points are pinned to instructions the rewrite
    /// replaced. When on, each point is moved to the instruction that came
    /// from the one it sat on (see
    /// [`engine::debug_info`](crate::engine::debug_info) for what is and isn't
    /// carried over).
    ///
    /// ```
    /// use hao::dotnet::il::{Document, Emitter, OpCode, SourceSpan};
    /// use hao::prelude::*;
    /// use hao_deob::Pipeline;
    ///
    /// fn main() -> Result<(), hao_deob::Error> {
    ///     let mut module = Module::new("App", ModuleKind::Dll, TargetRuntime::NetCore(9));
    ///     let class = module.add_static_class("App", "C")?;
    ///     let line = SourceSpan { start_line: 3, start_column: 1, end_line: 3, end_column: 9 };
    ///     let method = class.add_method(
    ///         Method::public_static("M", MethodSig::new_static(TypeSig::INT32, vec![])).with_body(
    ///             Emitter::build(|e| {
    ///                 e.set_document(Document::new("C.cs"));
    ///                 e.sequence_point(line);
    ///                 e.ldc_i4(1).ldc_i4(2).op(OpCode::Add).ret();
    ///             }),
    ///         ),
    ///     );
    ///
    ///     // Cleanup folds `1 + 2`; the method keeps its sequence point.
    ///     let _clean = Pipeline::new().keep_debug_info(true).run(module)?;
    ///     let method = method.get();
    ///     let body = method.body.as_ref().unwrap();
    ///     assert_eq!(body.instructions.len(), 2);
    ///     assert_eq!(body.debug.as_ref().unwrap().sequence_points.len(), 1);
    ///     Ok(())
    /// }
    /// ```
    pub fn keep_debug_info(mut self, keep: bool) -> Self {
        self.keep_debug_info = keep;
        self
    }

    /// Caps what unpacking a packed module may inflate its payload to, in
    /// bytes, for every deobfuscator of the run. A payload past the cap is
    /// left packed and reported. Without this each unpacker keeps its own
    /// limit
    /// ([`DEFAULT_MAX_INFLATED_BYTES`](crate::engine::compressor::DEFAULT_MAX_INFLATED_BYTES)
    /// for the built-ins).
    ///
    /// ```
    /// use hao_deob::Pipeline;
    ///
    /// let _pipeline = Pipeline::with_builtins().max_inflated_bytes(64 << 20);
    /// ```
    pub fn max_inflated_bytes(mut self, limit: usize) -> Self {
        self.options = self.options.with_max_inflated_bytes(limit);
        self
    }

    /// Which of the pipeline's deobfuscators recognize `module`, in pipeline
    /// order, without changing it. A module packed inside a loader stub shows
    /// what recognizes the stub; what is inside only shows once it is
    /// unpacked.
    ///
    /// ```
    /// use hao::prelude::*;
    /// use hao_deob::Pipeline;
    ///
    /// let module = Module::new("App", ModuleKind::Dll, TargetRuntime::NetCore(9));
    /// assert!(Pipeline::with_builtins().detect(&module).is_empty());
    /// ```
    pub fn detect(&self, module: &Module) -> Vec<DetectionResult> {
        self.deobfuscators
            .iter()
            .filter_map(|registered| {
                let confidence = registered.deobfuscator.detect(module);
                confidence.is_detected().then(|| DetectionResult {
                    name: registered.deobfuscator.name().to_owned(),
                    confidence,
                })
            })
            .collect()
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
    ///
    /// An error drops the module; [`run_reporting`](Self::run_reporting)
    /// keeps it.
    pub fn run_with(&mut self, module: Module, progress: &mut dyn Progress) -> Result<Module> {
        self.run_reporting(module, progress).into_result()
    }

    /// [`run_with`](Self::run_with), returning the module whether or not the
    /// run completed, with a [`PipelineReport`] of what ran. When a
    /// deobfuscator fails, the run stops there and the outcome carries the
    /// error next to the module as it was left.
    ///
    /// ```
    /// use hao::prelude::*;
    /// use hao_deob::{NoProgress, Pipeline};
    ///
    /// let module = Module::new("App", ModuleKind::Dll, TargetRuntime::NetCore(9));
    /// let outcome = Pipeline::with_builtins().run_reporting(module, &mut NoProgress);
    /// assert!(outcome.error.is_none());
    /// assert_eq!(outcome.report.rounds, 1);
    /// assert!(outcome.report.ran.is_empty(), "nothing recognized the module");
    /// let _module = outcome.module;
    /// ```
    pub fn run_reporting(
        &mut self,
        mut module: Module,
        progress: &mut dyn Progress,
    ) -> PipelineOutcome {
        progress.event(&ProgressEvent::Begin {
            deobfuscators: self.deobfuscators.len(),
        });
        let debug_info = self.keep_debug_info.then(|| DebugInfoSnapshot::of(&module));
        let mut report = PipelineReport::default();
        let error = self.run_rounds(&mut module, &mut report, progress).err();
        if let Some(debug_info) = debug_info {
            debug_info.restore();
        }
        progress.event(&ProgressEvent::End);
        PipelineOutcome {
            module,
            report,
            error,
        }
    }

    fn run_rounds(
        &mut self,
        module: &mut Module,
        report: &mut PipelineReport,
        progress: &mut dyn Progress,
    ) -> Result<()> {
        let count = self.deobfuscators.len();
        let mut runs = vec![0u32; count];
        let mut announced = vec![false; count];
        // Counts the changes made to the module, and remembers the count at
        // which each deobfuscator last found nothing to do: one that left the
        // module as it is now alone, or didn't recognize it, would do the same
        // again.
        let mut module_version = 0u64;
        let mut finished_at: Vec<Option<u64>> = vec![None; count];
        let mut simplifier = MethodSimplifier::new(default_block_leaves());
        loop {
            let mut changed = false;
            for (index, r) in self.deobfuscators.iter_mut().enumerate() {
                if runs[index] >= r.deobfuscator.max_runs()
                    || finished_at[index] == Some(module_version)
                {
                    continue;
                }
                let confidence = r.deobfuscator.detect(module);
                if confidence.is_detected() && !announced[index] {
                    announced[index] = true;
                    progress.event(&ProgressEvent::Detected {
                        name: r.deobfuscator.name().to_owned(),
                        confidence,
                    });
                }
                if r.forced || confidence.is_detected() {
                    let name = r.deobfuscator.name().to_owned();
                    if runs[index] == 0 {
                        report.ran.push(name.clone());
                    }
                    runs[index] += 1;
                    progress.event(&ProgressEvent::DeobfuscateBegin { name: name.clone() });
                    let outcome =
                        r.deobfuscator
                            .deobfuscate_with_options(module, &self.options, progress);
                    // Whatever it reports: a strategy may tidy up without asking
                    // for another round.
                    simplifier.module_changed();
                    progress.event(&ProgressEvent::DeobfuscateEnd { name });
                    if outcome? {
                        module_version += 1;
                        changed = true;
                        // It may find more in what it just produced.
                        finished_at[index] = None;
                    } else {
                        finished_at[index] = Some(module_version);
                    }
                } else {
                    finished_at[index] = Some(module_version);
                }
            }
            if self.cleanup && simplifier.run(module, progress) {
                module_version += 1;
                changed = true;
            }
            report.rounds += 1;
            if !changed {
                break;
            }
            if report.rounds >= self.max_rounds {
                report.hit_round_limit = true;
                if self.max_rounds > 1 {
                    progress.event(&round_limit_event(
                        format!("pipeline: still changing after {} rounds", self.max_rounds),
                        "pipeline".to_owned(),
                    ));
                }
                break;
            }
        }
        Ok(())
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

    /// Changes the module's name, then fails.
    struct Failing;
    impl Deobfuscator for Failing {
        fn name(&self) -> &str {
            "Failing"
        }
        fn deobfuscate(
            &mut self,
            module: &mut Module,
            _progress: &mut dyn Progress,
        ) -> Result<bool> {
            module.module.get_mut().name = "HalfDone".to_owned();
            Err(Error::deobfuscator("Failing", "gave up"))
        }
    }

    #[test]
    fn a_failed_run_still_hands_the_module_back() {
        let ran = std::rc::Rc::new(std::cell::Cell::new(false));
        let mut ended = false;
        let outcome = Pipeline::new()
            .with(Failing)
            .with(Spy(ran.clone()))
            .force(Spy(ran.clone()))
            .run_reporting(empty_module(), &mut |event: &ProgressEvent| {
                ended |= matches!(event, ProgressEvent::End);
            });
        assert_eq!(
            outcome.error.as_ref().map(ToString::to_string).as_deref(),
            Some("Failing: gave up")
        );
        assert_eq!(outcome.module.module.get().name, "HalfDone");
        assert_eq!(outcome.report.ran, ["Failing"]);
        assert!(!ran.get(), "the run stops at the failure");
        assert!(ended, "the sink still hears the end of the run");
        assert!(outcome.into_result().is_err());
    }

    #[test]
    fn a_report_says_what_ran_and_for_how_long() {
        let outcome = Pipeline::new()
            .max_rounds(3)
            .with(Counter {
                runs: Default::default(),
                changed_runs: u32::MAX,
                max_runs: u32::MAX,
            })
            .with(Spy(Default::default()))
            .run_reporting(empty_module(), &mut NoProgress);
        assert!(outcome.error.is_none());
        assert_eq!(outcome.report.rounds, 3);
        assert!(outcome.report.hit_round_limit);
        assert_eq!(outcome.report.ran, ["Counter"], "each name once");
    }

    #[test]
    fn detect_lists_what_recognizes_a_module_without_running_it() {
        let ran = std::rc::Rc::new(std::cell::Cell::new(false));
        let found = Pipeline::new()
            .with(Spy(ran.clone()))
            .with(Counter {
                runs: Default::default(),
                changed_runs: 0,
                max_runs: 1,
            })
            .detect(&empty_module());
        assert_eq!(found.len(), 1);
        assert_eq!(
            (found[0].name.as_str(), found[0].confidence),
            ("Counter", Detection::Certain)
        );
        assert!(!ran.get());
    }

    #[test]
    fn the_inflate_cap_reaches_the_unpacker_inside_a_protector() {
        use crate::deobfuscators::generic::UNREADABLE_PAYLOAD_EVENT;
        use crate::engine::compressor::tests::packed_module;
        use crate::ConfuserEx;

        let mut refused = false;
        let capped = Pipeline::new()
            .force(ConfuserEx)
            .max_inflated_bytes(16)
            .run_with(packed_module("Inner"), &mut |event: &ProgressEvent| {
                refused |= matches!(event, ProgressEvent::Custom { kind, .. }
                    if kind == UNREADABLE_PAYLOAD_EVENT);
            })
            .unwrap();
        assert_eq!(
            capped.module.get().name,
            packed_module("Inner").module.get().name,
            "a payload past the cap stays packed"
        );
        assert!(refused, "and the run says so");

        let unpacked = Pipeline::new()
            .force(ConfuserEx)
            .run(packed_module("Inner"))
            .unwrap();
        assert_eq!(unpacked.module.get().name, "Inner.dll");
    }

    #[test]
    fn a_method_keeps_its_sequence_points_only_when_asked() {
        use hao::dotnet::il::{Document, Emitter, OpCode, SourceSpan};
        use hao::prelude::*;
        let build = || {
            let mut module = Module::new("App", ModuleKind::Dll, TargetRuntime::NetCore(9));
            let class = module.add_static_class("App", "C").unwrap();
            let line = |line| SourceSpan {
                start_line: line,
                start_column: 1,
                end_line: line,
                end_column: 9,
            };
            let method = class.add_method(
                Method::public_static("M", MethodSig::new_static(TypeSig::INT32, vec![]))
                    .with_body(Emitter::build(|e| {
                        e.set_document(Document::new("C.cs"));
                        e.sequence_point(line(3));
                        e.ldc_i4(1).ldc_i4(2).op(OpCode::Add);
                        e.sequence_point(line(4));
                        e.ret();
                    })),
            );
            (module, method)
        };
        let lines = |method: &Entry<Method>| {
            let method = method.get();
            let body = method.body.as_ref().unwrap();
            assert_eq!(body.instructions.len(), 2, "1 + 2 was folded");
            body.debug.as_ref().map(|debug| {
                debug
                    .sequence_points
                    .iter()
                    .map(|point| (point.instruction, point.span.unwrap().start_line))
                    .collect::<Vec<_>>()
            })
        };

        let (module, method) = build();
        let _clean = Pipeline::new().run(module).unwrap();
        assert_eq!(lines(&method), None);

        let (module, method) = build();
        let _clean = Pipeline::new().keep_debug_info(true).run(module).unwrap();
        // Line 3's instructions were replaced by one new one; its point moves
        // to the next instruction that survived, which line 4 already marks.
        assert_eq!(lines(&method), Some(vec![(1, 3)]));
    }
}
