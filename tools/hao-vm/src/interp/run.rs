//! Starting a run: the [`Run`] builder, and the functions that cover its
//! common configurations.

use hao::dotnet::entries::{Entry, Method};
use hao::dotnet::il::MethodBody;

use super::{
    interpretable, run_top, Instantiation, RunCache, RunCaches, RunCtx, StaticStore, VmError,
    VmLimits, VmOptions, VmReport,
};
use crate::purity::Purity;
use crate::value::Value;
use crate::vm::OnMissing;

/// A run of a method or a body ([on its own](Run::body) or
/// [as a method's](Run::body_of)): what to run, with which arguments,
/// against which static store and under which options. Everything but the
/// target has a default, and one of four methods starts it:
///
/// - [`value`](Run::value): the value it returns, or `None`;
/// - [`explained`](Run::explained): the value, or why there is none;
/// - [`reported`](Run::reported): the value, if any, and the full [`VmReport`];
/// - [`explained_with_report`](Run::explained_with_report): the value or
///   why there is none, and the full [`VmReport`].
///
/// ```
/// use hao::dotnet::il::{Emitter, OpCode};
/// use hao_vm::{Limit, Run, StaticStore, Value, VmError, VmLimits, VmOptions};
///
/// // int Triple(int x) => x * 3;
/// let body = Emitter::build(|e| {
///     e.ldarg(0).ldc_i4(3).op(OpCode::Mul).ret();
/// });
/// let args = [Value::I32(7)];
/// assert_eq!(Run::body(&body).args(&args).value(), Some(Value::I32(21)));
///
/// // With a store to keep statics in, and a tight step budget.
/// let mut statics = StaticStore::new();
/// let options = VmOptions {
///     limits: VmLimits { steps: 2, ..VmLimits::default() },
///     ..VmOptions::default()
/// };
/// let run = Run::body(&body).args(&args).statics(&mut statics).options(options);
/// assert!(matches!(run.explained(), Err(VmError::LimitExceeded(Limit::Steps))));
/// ```
#[must_use = "a run starts when `value`, `explained`, `reported` or `explained_with_report` is called"]
pub struct Run<'a> {
    target: Target<'a>,
    args: &'a [Value],
    instantiation: Instantiation,
    statics: Option<&'a mut StaticStore>,
    options: VmOptions<'a>,
    caches: Option<&'a mut RunCache>,
}

enum Target<'a> {
    Method(&'a Entry<Method>),
    Body(&'a MethodBody),
    BodyOf(&'a Entry<Method>, &'a MethodBody),
}

impl<'a> Run<'a> {
    /// A run of an in-module `method`. An instance method takes its receiver
    /// (`this`) as argument 0; build one with
    /// [`ObjectBuilder`](crate::value::ObjectBuilder).
    pub fn method(method: &'a Entry<Method>) -> Self {
        Self::of(Target::Method(method))
    }

    /// A run of a body on its own. Without a [store](Self::statics) it may
    /// not touch static fields (see [`is_interpretable`](super::is_interpretable)), and gives no value
    /// when a method it calls writes one
    /// ([`Impurity::StaticWrite`](crate::Impurity::StaticWrite)): the value
    /// it computes then replaces a call without dropping a write.
    pub fn body(body: &'a MethodBody) -> Self {
        Self::of(Target::Body(body))
    }

    /// A run of `body` as the body of `method`: a body held apart from its
    /// method (a copy being rewritten, say) that runs in the method's place.
    ///
    /// The frame is the method's, as a callee's is. Its declaring type is
    /// [used](crate::StaticsUsed::types), and initialized first when the run
    /// [initializes types](VmOptions::init_types); its arguments are passed
    /// as its signature says; and it is the method a
    /// [`StopSite`](crate::StopSite) and a debugger name. `method`'s own
    /// body is what a call back to it runs.
    ///
    /// What the run may do with statics is what a bare [`body`](Self::body)
    /// may: nothing without a [store](Self::statics).
    ///
    /// ```
    /// use hao::dotnet::il::Emitter;
    /// use hao::prelude::*;
    /// use hao_vm::{Run, Value, VmOptions};
    ///
    /// // static class Holder { static int One() => 1; }
    /// let mut module = Module::new("Demo", ModuleKind::Dll, TargetRuntime::NetCore(9));
    /// let holder = module.add_static_class("Demo", "Holder").unwrap();
    /// let body = Emitter::build(|e| {
    ///     e.ldc_i4(1).ret();
    /// });
    /// let signature = MethodSig::new_static(TypeSig::INT32, vec![]);
    /// let one = holder.add_method(Method::public_static("One", signature).with_body(body.clone()));
    ///
    /// let options = VmOptions { record_statics: true, ..VmOptions::default() };
    /// let (value, report) = Run::body_of(&one, &body).options(options).reported().unwrap();
    /// assert_eq!(value, Some(Value::I32(1)));
    /// assert_eq!(report.statics.unwrap().types[0].ty, holder);
    ///
    /// // The body alone belongs to no type.
    /// let (_, report) = Run::body(&body).options(options).reported().unwrap();
    /// assert!(report.statics.unwrap().types.is_empty());
    /// ```
    pub fn body_of(method: &'a Entry<Method>, body: &'a MethodBody) -> Self {
        Self::of(Target::BodyOf(method, body))
    }

    fn of(target: Target<'a>) -> Self {
        Self {
            target,
            args: &[],
            instantiation: Instantiation::default(),
            statics: None,
            options: VmOptions::default(),
            caches: None,
        }
    }

    /// The arguments, `this` first for an instance method. None by default.
    pub fn args(mut self, args: &'a [Value]) -> Self {
        self.args = args;
        self
    }

    /// The type arguments a generic method, or a method of a generic type,
    /// runs under: its `!n` are `type_args`, its `!!n` `method_args`, and the
    /// statics it reaches are those of its type's instantiation.
    pub fn instantiation(mut self, instantiation: Instantiation) -> Self {
        self.instantiation = instantiation;
        self
    }

    /// The static store to run against, so static state (filled by a
    /// `.cctor` or a previous run) persists across runs. A method gets a
    /// fresh one by default.
    pub fn statics(mut self, statics: &'a mut StaticStore) -> Self {
        self.statics = Some(statics);
        self
    }

    /// The limits, host and policies to run under;
    /// [`VmOptions::default`] unless set.
    pub fn options(mut self, options: VmOptions<'a>) -> Self {
        self.options = options;
        self
    }

    /// A cache of metadata lookups shared with other runs of the same
    /// module (see [`RunCache`]). A run keeps its own by default.
    pub fn caches(mut self, caches: &'a mut RunCache) -> Self {
        self.caches = Some(caches);
        self
    }

    /// The value the run returns; `None` when the target can't be
    /// interpreted, the run stopped or threw, or the value isn't known.
    pub fn value(self) -> Option<Value> {
        self.reported().ok()?.0
    }

    /// The value the run returns, or why it gave none.
    pub fn explained(self) -> Result<Value, VmError> {
        let on_missing = self.options.on_missing;
        let (value, report) = self.reported()?;
        value.ok_or_else(|| failure(report, on_missing))
    }

    /// The value the run returns or why it gave none, as
    /// [`explained`](Self::explained) gives them, and the report of what it
    /// ran into either way: for a caller that wants the reason and something
    /// the report alone holds, such as the
    /// [statics the run used](VmReport::statics).
    ///
    /// A target that can't be interpreted at all has an empty report. An
    /// [`Unresolved`](VmError::Unresolved) error holds a copy of the report
    /// without its [`statics`](VmReport::statics).
    ///
    /// ```
    /// use hao::dotnet::il::Emitter;
    /// use hao_vm::{Run, Value, VmError};
    ///
    /// // int Identity(int x) => x;
    /// let body = Emitter::build(|e| {
    ///     e.ldarg(0).ret();
    /// });
    /// let (outcome, report) = Run::body(&body).args(&[Value::I32(7)]).explained_with_report();
    /// assert_eq!(outcome.unwrap(), Value::I32(7));
    /// assert_eq!(report.steps, 2);
    ///
    /// let (outcome, report) = Run::body(&body).args(&[Value::Unknown]).explained_with_report();
    /// assert!(matches!(outcome, Err(VmError::Unresolved(_))));
    /// assert_eq!(report.steps, 2);
    /// ```
    pub fn explained_with_report(self) -> (Result<Value, VmError>, VmReport) {
        let on_missing = self.options.on_missing;
        match self.reported() {
            Ok((Some(value), report)) => (Ok(value), report),
            Ok((None, mut report)) => {
                let statics = report.statics.take();
                let error = failure(report.clone(), on_missing);
                report.statics = statics;
                (Err(error), report)
            }
            Err(error) => (Err(error), VmReport::default()),
        }
    }

    /// The value the run returned, if it returned a known one, with the
    /// report of what it ran into. `Err` only when the target can't be
    /// interpreted at all (no body, or a shape rejected up front).
    pub fn reported(self) -> Result<(Option<Value>, VmReport), VmError> {
        let Run {
            target,
            args,
            instantiation,
            statics,
            options,
            caches,
        } = self;
        // The body stays borrowed from the method for the whole run.
        let guard;
        let (method, body, has_own_store) = match target {
            Target::Method(method) => {
                guard = method.get();
                let body = guard.body.as_ref().ok_or(VmError::NotInterpretable)?;
                (Some(method), body, true)
            }
            Target::Body(body) => (None, body, false),
            Target::BodyOf(method, body) => (Some(method), body, false),
        };
        // A body with no store has nowhere to keep a static write, so it
        // may not name a static, and a write made anywhere in the run costs
        // it its value.
        let keeps_statics = has_own_store || statics.is_some();
        let runnable = interpretable(body, keeps_statics, options.host.external);
        if !runnable {
            return Err(VmError::NotInterpretable);
        }
        let guard = match options.purity {
            Purity::ArgumentsOnly => Some(crate::provenance::guard_run(true)),
            Purity::Permissive | Purity::Strict => {
                (!keeps_statics).then(|| crate::provenance::guard_run(false))
            }
        };
        let mut fresh = StaticStore::new();
        let statics = statics.unwrap_or(&mut fresh);
        let mut report = VmReport::default();
        if options.record_statics {
            report.statics = Some(Box::default());
        }
        let mut own_caches = RunCaches::default();
        let caches = match caches {
            Some(shared) => {
                shared.0.start_run(options.host.external);
                &mut shared.0
            }
            None => &mut own_caches,
        };
        let run = &mut RunCtx::new(options, statics, &mut report, caches);
        let mut value = run_top(method, body, args, instantiation, run).filter(Value::is_known);
        if guard.is_some() {
            if let Some(refused) = crate::provenance::refused() {
                report.impurity.get_or_insert_with(|| Box::new(refused));
            }
            if report.impurity.is_some() {
                value = None;
            }
        }
        drop(guard);
        Ok((value, report))
    }
}

/// Why a run that gave no known value stopped.
fn failure(report: VmReport, on_missing: OnMissing) -> VmError {
    if report.stopped {
        return VmError::Stopped;
    }
    if let (Some(description), Some(exception)) = (report.thrown.clone(), report.exception.clone())
    {
        return VmError::Threw {
            description,
            exception,
        };
    }
    if let Some(limit) = report.limit_hit {
        return VmError::LimitExceeded(limit);
    }
    if let Some(impurity) = report.impurity {
        return VmError::Impure(*impurity);
    }
    if let Some(opcode) = report.not_modeled {
        return VmError::NotModeled(opcode);
    }
    match report.missing {
        // A disabled opcode under the `Error` policy surfaces loudly; under
        // `Bail` it is an ordinary "couldn't fold".
        Some(opcode) if on_missing == OnMissing::Error => VmError::MissingCapability(opcode),
        _ => VmError::Unresolved(Box::new(report)),
    }
}

/// Interprets `body` with concrete `args`, returning the value it returns, if
/// the method [is interpretable](super::is_interpretable), terminates within
/// [`DEFAULT_BUDGET`](crate::interp::DEFAULT_BUDGET) steps, and returns a known value.
pub fn eval(body: &MethodBody, args: &[Value]) -> Option<Value> {
    Run::body(body).args(args).value()
}

/// [`eval`] with an explicit step budget.
#[deprecated(
    note = "use `Run::body(body).args(args).options(options).value()` with `VmLimits::steps` set in the options`"
)]
pub fn eval_with_budget(body: &MethodBody, args: &[Value], budget: usize) -> Option<Value> {
    let limits = VmLimits {
        steps: budget,
        ..VmLimits::default()
    };
    let options = VmOptions {
        limits,
        ..VmOptions::default()
    };
    Run::body(body).args(args).options(options).value()
}

/// Like [`eval`], but under [`Purity::Strict`]: `None` as well when the body
/// (or a method it calls) reaches an unmodeled call, a call with an effect or
/// that reads the environment, or a P/Invoke call. A value it returns can
/// replace the call it was computed for.
pub fn eval_pure(body: &MethodBody, args: &[Value]) -> Option<Value> {
    let options = VmOptions {
        purity: Purity::Strict,
        ..VmOptions::default()
    };
    Run::body(body).args(args).options(options).value()
}

/// Like [`eval`], but sharing `statics` across calls and permitting `ldsfld`/
/// `stsfld` (which stateless [`eval`] rejects, since inlining a method that
/// writes a global would drop the write): a decoder, then the decrypter that
/// reads what it wrote, run against one static store.
#[deprecated(note = "use `Run::body(body).args(args).statics(statics).value()`")]
pub fn eval_with_statics(
    body: &MethodBody,
    args: &[Value],
    statics: &mut StaticStore,
) -> Option<Value> {
    Run::body(body).args(args).statics(statics).value()
}

/// [`eval_with_statics`] with explicit [`VmOptions`] — e.g. a
/// [`resource provider`](crate::DefaultIntrinsics::resources) so a decrypter (or the `.cctor`
/// that primes it) can read an embedded manifest resource.
#[deprecated(note = "use `Run::body(body).args(args).statics(statics).options(opts).value()`")]
pub fn eval_with_statics_options(
    body: &MethodBody,
    args: &[Value],
    statics: &mut StaticStore,
    opts: VmOptions<'_>,
) -> Option<Value> {
    Run::body(body)
        .args(args)
        .statics(statics)
        .options(opts)
        .value()
}

/// Interprets an in-module `method` with concrete `args`, returning the value it
/// computes. An instance method takes its receiver (`this`) as argument 0 — build
/// one with [`ObjectBuilder`](crate::value::ObjectBuilder). It uses a fresh
/// static store (see [`Run::statics`] to share one, e.g. after running type
/// initializers).
///
/// Returns `None` if the method has no body, isn't interpretable, needs an
/// argument that isn't known, or exceeds the step budget.
pub fn run_method(method: &Entry<Method>, args: &[Value]) -> Option<Value> {
    Run::method(method).args(args).value()
}

/// [`run_method`] against a caller-supplied static store, so static state (filled
/// by a `.cctor` or a previous call) persists across invocations.
#[deprecated(note = "use `Run::method(method).args(args).statics(statics).value()`")]
pub fn run_method_with(
    method: &Entry<Method>,
    args: &[Value],
    statics: &mut StaticStore,
) -> Option<Value> {
    Run::method(method).args(args).statics(statics).value()
}

/// [`run_method_with`] under explicit [`VmOptions`] — e.g. to raise the step
/// budget or set [`io`](crate::DefaultIntrinsics::io) so the method may read files.
#[deprecated(note = "use `Run::method(method).args(args).statics(statics).options(opts).value()`")]
pub fn run_method_with_options(
    method: &Entry<Method>,
    args: &[Value],
    statics: &mut StaticStore,
    opts: VmOptions<'_>,
) -> Option<Value> {
    Run::method(method)
        .args(args)
        .statics(statics)
        .options(opts)
        .value()
}

/// [`run_method`] with a static store and options, for a generic method, or a method of a
/// generic type, under `instantiation`: `Default<int>` is
/// `run_method_instantiated(&default, &Instantiation::new(vec![], vec![TypeSig::INT32]), …)`
/// (see [`Run::instantiation`]).
pub fn run_method_instantiated(
    method: &Entry<Method>,
    instantiation: &Instantiation,
    args: &[Value],
    statics: &mut StaticStore,
    opts: VmOptions<'_>,
) -> Option<Value> {
    Run::method(method)
        .args(args)
        .instantiation(instantiation.clone())
        .statics(statics)
        .options(opts)
        .value()
}

/// Like [`run_method`], but on failure returns *why* — in particular the
/// unmodeled BCL/intrinsic calls it hit — instead of a bare `None`.
pub fn run_method_explained(method: &Entry<Method>, args: &[Value]) -> Result<Value, VmError> {
    Run::method(method).args(args).explained()
}

/// [`run_method_explained`] with an explicit static store and options.
#[deprecated(
    note = "use `Run::method(method).args(args).statics(statics).options(opts).explained()`"
)]
pub fn run_method_explained_with(
    method: &Entry<Method>,
    args: &[Value],
    statics: &mut StaticStore,
    opts: VmOptions<'_>,
) -> Result<Value, VmError> {
    Run::method(method)
        .args(args)
        .statics(statics)
        .options(opts)
        .explained()
}

/// Like [`run_method_explained_with`], but always returns the [`VmReport`]
/// alongside the folded value (if the run produced a known one), whatever the
/// outcome (see [`Run::reported`]).
#[deprecated(
    note = "use `Run::method(method).args(args).statics(statics).options(opts).reported()`"
)]
pub fn run_method_reported_with(
    method: &Entry<Method>,
    args: &[Value],
    statics: &mut StaticStore,
    opts: VmOptions<'_>,
) -> Result<(Option<Value>, VmReport), VmError> {
    Run::method(method)
        .args(args)
        .statics(statics)
        .options(opts)
        .reported()
}
