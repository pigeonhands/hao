//! A bounded concrete interpreter for side-effect-free methods.
//!
//! Where [`emul`](crate::emul) abstractly interprets one straight-line
//! run (and bails at the first branch), this executes a whole method with
//! *concrete* arguments, following branches and loops with a program counter
//! until it hits `ret` — bounded by a step budget so it always terminates.
//!
//! It only runs methods that pass [`is_interpretable`]: value computation,
//! local/argument traffic and control flow, plus the field and array access and
//! the interpreter-modeled calls it supports (and, via
//! [`is_interpretable_with_statics`], static fields) — but no exception handling.
//! That makes it safe to replace a call to such a method with the value it returns,
//! and it is exactly what the numeric constant decoders obfuscators emit (pure
//! integer math, often with a loop) reduce to.

use std::cell::RefCell;
use std::rc::Rc;

use hao::dotnet::entries::{Entry, Field, Method, TypeDefOrRef};
use hao::dotnet::il::{Instruction, MemberToken, MethodBody, OpCode, Operand};

use crate::debug::{DebugAction, DebugHook, Frame};
use crate::emul::Emulator;
use crate::pinvoke::{ExternCall, ExternHandler, ExternOutcome};
pub use crate::statics::StaticStore;
use crate::value::{Object, ObjectState, Value};
use crate::vm::{OnMissing, OpCodeHandle, Vm};
use crate::{intrinsics, opcodes};

/// Instructions executed before giving up — guards loops and non-termination.
pub const DEFAULT_BUDGET: usize = 1 << 20;

/// A host for the VM's file reads (`File.ReadAllBytes`/`File.ReadAllText`). The
/// interpreter never touches the filesystem itself — it calls through this trait
/// only when one is supplied in [`VmOptions::io`], so the embedder decides what,
/// if anything, a file read means. That keeps the core sandboxed and portable:
/// native code can plug in [`StdFileIo`] (real `std::fs`), while a `wasm32` build
/// — where `std::fs` isn't available — can back it with a virtual filesystem, a
/// bundled asset map, an async fetch bridge, or a deny-all that returns `None`.
///
/// `read` returns the file's raw bytes, or `None` if the path is unknown or
/// access is denied; a `None` makes the originating call degrade to `Unknown`,
/// just like any unmodeled BCL method.
pub trait FileIo {
    /// The bytes of the file at `path`, or `None` if unavailable/denied.
    fn read(&self, path: &str) -> Option<Vec<u8>>;
}

/// A [`FileIo`] backed by the real filesystem via [`std::fs`]. Available with the
/// default `std-fs` feature; a build without it (e.g. `wasm32`, which has no
/// filesystem) must supply its own [`FileIo`]. Any read error (missing file,
/// permission denied) becomes `None`.
#[cfg(feature = "std-fs")]
#[derive(Clone, Copy, Debug, Default)]
pub struct StdFileIo;

#[cfg(feature = "std-fs")]
impl FileIo for StdFileIo {
    fn read(&self, path: &str) -> Option<Vec<u8>> {
        std::fs::read(path).ok()
    }
}

/// A host for the VM's embedded-resource reads
/// (`Assembly.GetManifestResourceStream`). Like [`FileIo`], the interpreter calls
/// through this only when one is supplied in [`VmOptions::resources`], so the
/// embedder decides what a resource name resolves to — typically a module's
/// [`ManifestResource`](hao::dotnet::entries::ManifestResource) bytes. With none,
/// `GetManifestResourceStream` degrades to `Unknown`, like any unmodeled call.
///
/// `resource` returns the named resource's raw bytes, or `None` if it is unknown.
pub trait ResourceProvider {
    /// The bytes of the manifest resource named `name`, or `None` if unavailable.
    fn resource(&self, name: &str) -> Option<Vec<u8>>;
}

/// A host for environment-dependent BCL values the interpreter would otherwise
/// have to guess (e.g. `Environment.ProcessorCount`). Like [`FileIo`], the
/// interpreter calls through this only when one is supplied in
/// [`VmOptions::env`]; with none, those reads degrade to `Unknown`. Supplying one
/// lets a deobfuscator fold an environment predicate to a concrete, controlled
/// value — a decrypter keyed on `ProcessorCount` collapses to a constant.
pub trait EnvProvider {
    /// The value to report for `System.Environment.ProcessorCount`.
    fn processor_count(&self) -> i32;
}

/// A resource limit the interpreter stopped on (see [`VmError::LimitExceeded`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
pub enum Limit {
    /// The cumulative instruction budget ([`VmLimits::steps`]) was exhausted —
    /// typically a non-terminating loop in hostile input.
    Steps,
    /// The nested in-module call depth ([`VmLimits::call_depth`]) was exceeded —
    /// typically runaway recursion.
    CallDepth,
    /// A `newarr` asked for more elements than [`VmLimits::array_len`] — a
    /// memory-exhaustion vector.
    ArrayLen,
}

/// Bounds on a single VM run, so a hostile or obfuscated input cannot exhaust
/// the host (non-terminating loop, runaway recursion, huge allocation). Start
/// from [`VmLimits::default`] and tighten as needed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VmLimits {
    /// Total instructions executed across the whole run (including nested calls)
    /// before it bails. Cumulative, not per-frame — so deep call chains can't
    /// multiply the budget.
    pub steps: usize,
    /// Maximum nested in-module call depth before giving up.
    pub call_depth: usize,
    /// The largest `newarr` length still modeled as a real array; a larger known
    /// length bails rather than allocating.
    pub array_len: i32,
}

impl Default for VmLimits {
    fn default() -> Self {
        Self {
            steps: DEFAULT_BUDGET,
            call_depth: MAX_CALL_DEPTH,
            array_len: crate::emul::MAX_MODELED_ARRAY_LEN,
        }
    }
}

/// The embedder-supplied capabilities a run may reach out through — file reads,
/// embedded resources, environment values, and a debugger. Each is `None` by
/// default, which keeps a run fully sandboxed: the corresponding BCL calls
/// degrade to `Unknown` (or, for `debug`, nothing observes the run) rather than
/// touching the outside world. Bundle them here and hand the whole `Host` to the
/// parts of the VM that model effectful calls, instead of threading four
/// separate options.
#[derive(Clone, Copy, Default)]
pub struct Host<'a> {
    /// The file-read host, or `None` (the default) to keep the run fully
    /// sandboxed. When `None`, `File.ReadAllBytes`/`ReadAllText` degrade to
    /// `Unknown` instead of touching any filesystem. Set it only to interpret
    /// code whose result genuinely depends on reading a file, and only with a
    /// handler you trust (see [`StdFileIo`] for the native filesystem).
    pub io: Option<&'a dyn FileIo>,
    /// The embedded-resource host, or `None` (the default). When `None`,
    /// `Assembly.GetManifestResourceStream` degrades to `Unknown`; set it to
    /// interpret a decrypter that reads a key/blob from a manifest resource (a
    /// deobfuscator backs it with the module's own resources).
    pub resources: Option<&'a dyn ResourceProvider>,
    /// The environment-value host, or `None` (the default). When `None`,
    /// `Environment.ProcessorCount` and friends degrade to `Unknown`; set it to
    /// fold an environment-keyed predicate to a concrete, controlled value.
    pub env: Option<&'a dyn EnvProvider>,
    /// A debugger, or `None` (the default): sees every instruction before it
    /// executes and can change the frame, jump, or stop (see [`DebugHook`]).
    pub debug: Option<&'a dyn DebugHook>,
    /// The native-call host, or `None` (the default). When `None`, a `call` to a
    /// P/Invoke (`extern`) method is unevaluable (as before this hook); set it to
    /// resolve such calls with canned values or a real native library — see
    /// [`ExternHandler`].
    pub pinvoke: Option<&'a dyn ExternHandler>,
}

impl std::fmt::Debug for Host<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Host")
            .field("io", &self.io.is_some())
            .field("resources", &self.resources.is_some())
            .field("env", &self.env.is_some())
            .field("debug", &self.debug.is_some())
            .field("pinvoke", &self.pinvoke.is_some())
            .finish()
    }
}

/// Tunables for a VM run. Start from [`VmOptions::default`] and adjust fields;
/// [`eval`] and [`run_method`] use the defaults (sandboxed, no file IO).
#[derive(Clone, Copy, Default)]
pub struct VmOptions<'a> {
    /// Resource bounds for the run (step budget, call depth, array size) — so a
    /// hostile or obfuscated input cannot exhaust the host.
    pub limits: VmLimits,
    /// The embedder-supplied capabilities the run may reach through (file IO,
    /// resources, environment, debugger). Default is fully sandboxed — see
    /// [`Host`].
    pub host: Host<'a>,
    /// The VM whose per-opcode handles drive this run, or `None` (the default)
    /// for the plain interpreter (every opcode uses its built-in semantics). Set
    /// it to restrict the runnable opcodes (sandboxing untrusted IL) or to
    /// override/trace specific opcodes — see [`Vm`].
    pub vm: Option<&'a Vm>,
    /// What to do when the run reaches an opcode the [`vm`](Self::vm) disables.
    /// Default [`OnMissing::Error`]. Ignored when no `vm` is installed (every
    /// opcode is available).
    pub on_missing: OnMissing,
    /// Initialize types as .NET does (`false` by default): a type's static
    /// constructor runs on its first use in a run (a static field read or
    /// written, or a method of it run), once per [`StaticStore`]. Off, statics
    /// hold only what the caller put there (e.g. by running `.cctor`s itself),
    /// and a static no one wrote reads as `Unknown`.
    pub init_types: bool,
}

impl std::fmt::Debug for VmOptions<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VmOptions")
            .field("limits", &self.limits)
            .field("host", &self.host)
            .field("vm", &self.vm.is_some())
            .field("on_missing", &self.on_missing)
            .field("init_types", &self.init_types)
            .finish()
    }
}

/// Interprets `body` with concrete `args`, returning the value it returns, if
/// the method [is interpretable](is_interpretable), terminates within
/// [`DEFAULT_BUDGET`] steps, and returns a known value.
pub fn eval(body: &MethodBody, args: &[Value]) -> Option<Value> {
    eval_with_budget(body, args, DEFAULT_BUDGET)
}

/// [`eval`] with an explicit step budget.
pub fn eval_with_budget(body: &MethodBody, args: &[Value], budget: usize) -> Option<Value> {
    if !is_interpretable(body) {
        return None;
    }
    let opts = VmOptions {
        limits: VmLimits {
            steps: budget,
            ..VmLimits::default()
        },
        ..VmOptions::default()
    };
    run(
        None,
        body,
        args,
        opts,
        &mut StaticStore::new(),
        0,
        &mut VmReport::default(),
    )
    .filter(Value::is_known)
}

/// Like [`eval`], but sharing `statics` across calls and permitting `ldsfld`/
/// `stsfld` (which stateless [`eval`] rejects, since inlining a method that
/// writes a global would drop the write). Used by the ConfuserEx constants
/// strategy to run a decoder, then its decrypter, against one static store.
pub fn eval_with_statics(
    body: &MethodBody,
    args: &[Value],
    statics: &mut StaticStore,
) -> Option<Value> {
    eval_with_statics_options(body, args, statics, VmOptions::default())
}

/// [`eval_with_statics`] with explicit [`VmOptions`] — e.g. a
/// [`resource provider`](VmOptions::resources) so a decrypter (or the `.cctor`
/// that primes it) can read an embedded manifest resource.
pub fn eval_with_statics_options(
    body: &MethodBody,
    args: &[Value],
    statics: &mut StaticStore,
    opts: VmOptions<'_>,
) -> Option<Value> {
    if !is_interpretable_with_statics(body) {
        return None;
    }
    run(None, body, args, opts, statics, 0, &mut VmReport::default()).filter(Value::is_known)
}

/// Interprets an in-module `method` with concrete `args`, returning the value it
/// computes. An instance method takes its receiver (`this`) as argument 0 — build
/// one with [`ObjectBuilder`](crate::value::ObjectBuilder). This is the entry
/// point for running a method of a loaded module straight from its
/// [`Method`] entry; it uses a fresh static store (see [`run_method_with`] to
/// share one, e.g. after running type initializers).
///
/// Returns `None` if the method has no body, isn't interpretable, needs an
/// argument that isn't known, or exceeds the step budget.
pub fn run_method(method: &Entry<Method>, args: &[Value]) -> Option<Value> {
    run_method_with(method, args, &mut StaticStore::new())
}

/// [`run_method`] against a caller-supplied static store, so static state (filled
/// by a `.cctor` or a previous call) persists across invocations.
pub fn run_method_with(
    method: &Entry<Method>,
    args: &[Value],
    statics: &mut StaticStore,
) -> Option<Value> {
    run_method_with_options(method, args, statics, VmOptions::default())
}

/// [`run_method_with`] under explicit [`VmOptions`] — e.g. to raise the step
/// budget or set [`io`](VmOptions::io) so the method may read files.
pub fn run_method_with_options(
    method: &Entry<Method>,
    args: &[Value],
    statics: &mut StaticStore,
    opts: VmOptions<'_>,
) -> Option<Value> {
    // Borrow the body straight from the entry: `run` only needs an owned copy when
    // a debugger edits it, which it makes itself (its `Cow`), so the common path
    // avoids deep-cloning the whole body.
    let guard = method.get();
    let body = guard.body.as_ref()?;
    if !is_interpretable_with_statics(body) {
        return None;
    }
    run(
        Some(method),
        body,
        args,
        opts,
        statics,
        0,
        &mut VmReport::default(),
    )
    .filter(Value::is_known)
}

/// What the interpreter collected about why a run produced no foldable value.
#[derive(Debug, Default, Clone)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct VmReport {
    /// BCL/intrinsic methods called that the interpreter does not model, in the
    /// order encountered. The first is usually the thing to implement next.
    pub unmodeled_calls: Vec<String>,
    /// A debugger stopped the run.
    pub stopped: bool,
    /// Total instructions executed so far — cumulative across nested calls, so
    /// this is what the step budget ([`VmLimits::steps`]) is checked against.
    pub steps: usize,
    /// Set when the run bailed on a resource limit (see [`VmError::LimitExceeded`]).
    pub limit_hit: Option<Limit>,
    /// Set when the run reached an opcode the installed [`Vm`] disables (no
    /// registered handle) — recorded whatever the [`OnMissing`] policy, so even a
    /// silent bail says which opcode stopped it.
    pub missing: Option<OpCode>,
}

/// Why [`run_method_explained`] could not fold a concrete value.
#[derive(Debug, Clone)]
pub enum VmError {
    /// The body uses IL outside the interpretable subset.
    NotInterpretable,
    /// Interpretation bailed or left only an `Unknown` value; `report` lists the
    /// unmodeled calls encountered along the way.
    Unresolved(VmReport),
    /// A debugger ([`VmOptions::debug`]) stopped the run.
    Stopped,
    /// The run exceeded a resource limit (non-terminating loop, runaway
    /// recursion, or an oversized allocation) — bounded work on hostile input.
    LimitExceeded(Limit),
    /// The run reached an opcode the installed [`Vm`] disables, under the
    /// [`OnMissing::Error`] policy. Carries the offending opcode.
    MissingCapability(OpCode),
}

impl std::fmt::Display for VmError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            VmError::NotInterpretable => f.write_str("method is not interpretable"),
            VmError::Stopped => f.write_str("stopped by the debugger"),
            VmError::LimitExceeded(limit) => match limit {
                Limit::Steps => f.write_str("exceeded the step budget"),
                Limit::CallDepth => f.write_str("exceeded the call-depth limit"),
                Limit::ArrayLen => f.write_str("exceeded the array-length limit"),
            },
            VmError::MissingCapability(op) => {
                write!(f, "opcode `{op}` is not enabled in this VM")
            }
            VmError::Unresolved(r) if r.unmodeled_calls.is_empty() => {
                f.write_str("could not fold a concrete value")
            }
            VmError::Unresolved(r) => {
                write!(
                    f,
                    "unimplemented intrinsic(s): {}",
                    r.unmodeled_calls.join(", ")
                )
            }
        }
    }
}

/// Like [`run_method`], but on failure returns *why* — in particular the
/// unmodeled BCL/intrinsic calls it hit — instead of a bare `None`.
pub fn run_method_explained(method: &Entry<Method>, args: &[Value]) -> Result<Value, VmError> {
    run_method_explained_with(method, args, &mut StaticStore::new(), VmOptions::default())
}

/// [`run_method_explained`] with an explicit static store and options.
pub fn run_method_explained_with(
    method: &Entry<Method>,
    args: &[Value],
    statics: &mut StaticStore,
    opts: VmOptions<'_>,
) -> Result<Value, VmError> {
    let guard = method.get();
    let body = guard.body.as_ref().ok_or(VmError::NotInterpretable)?;
    if !is_interpretable_with_statics(body) {
        return Err(VmError::NotInterpretable);
    }
    let mut report = VmReport::default();
    match run(Some(method), body, args, opts, statics, 0, &mut report).filter(Value::is_known) {
        Some(v) => Ok(v),
        None if report.stopped => Err(VmError::Stopped),
        None if report.limit_hit.is_some() => {
            Err(VmError::LimitExceeded(report.limit_hit.unwrap()))
        }
        // A disabled opcode under the `Error` policy surfaces loudly; under
        // `Bail` it is an ordinary "couldn't fold".
        None if report.missing.is_some() && opts.on_missing == OnMissing::Error => {
            Err(VmError::MissingCapability(report.missing.unwrap()))
        }
        None => Err(VmError::Unresolved(report)),
    }
}

/// Like [`run_method_explained_with`], but always returns the [`VmReport`]
/// alongside the folded value (if the run produced a known one), whatever the
/// outcome. For a caller that wants to inspect *why* a run did or did not fold —
/// the unmodeled calls it hit, the limit it tripped, the opcode it was missing —
/// rather than only a success/error. `Err` only when the method cannot be
/// interpreted at all (no body, or a shape the interpreter rejects up front).
pub fn run_method_reported_with(
    method: &Entry<Method>,
    args: &[Value],
    statics: &mut StaticStore,
    opts: VmOptions<'_>,
) -> Result<(Option<Value>, VmReport), VmError> {
    let guard = method.get();
    let body = guard.body.as_ref().ok_or(VmError::NotInterpretable)?;
    if !is_interpretable_with_statics(body) {
        return Err(VmError::NotInterpretable);
    }
    let mut report = VmReport::default();
    let value =
        run(Some(method), body, args, opts, statics, 0, &mut report).filter(Value::is_known);
    Ok((value, report))
}

/// Maximum nested in-module call depth before giving up (guards recursion).
pub(crate) const MAX_CALL_DEPTH: usize = 64;

/// Initializes the type declaring static `field` (see [`VmOptions::init_types`]).
fn init_owner(
    field: &Entry<Field>,
    statics: &mut StaticStore,
    opts: VmOptions<'_>,
    depth: usize,
    report: &mut VmReport,
) {
    let owner = field.get().declaring_type.upgrade();
    if let Some(ty) = owner {
        crate::statics::ensure_init(&ty, statics, opts, depth, report);
    }
}

/// The outcome of executing one instruction: what the driver loop should do with
/// the program counter next. This is the unit the single opcode-semantics core
/// ([`builtin_step`]) speaks, so the concrete pc-loop (here) and later an
/// abstract driver share one set of handlers.
pub enum Step {
    /// Fall through to the next instruction (`pc + 1`).
    Advance,
    /// Jump to an absolute instruction index.
    Jump(usize),
    /// The method returned this value (`ret`).
    Return(Value),
    /// Couldn't evaluate — abandon the whole run (the `None`-is-a-bail contract).
    Bail,
}

/// The run-scoped context a context-needing handler reaches through: the shared
/// static store, the report, the call depth, the options, and the current
/// instruction stream + pc (for branch targets and the call-site lookups that
/// read neighbouring instructions). Built fresh per instruction over reborrows,
/// so it holds no state of its own beyond `pc`.
pub struct Ctx<'c, 'm> {
    pub opts: VmOptions<'m>,
    pub statics: &'c mut StaticStore,
    pub depth: usize,
    pub report: &'c mut VmReport,
    pub code: &'c [Instruction],
    pub pc: usize,
}

pub(crate) fn run(
    method: Option<&Entry<Method>>,
    body: &MethodBody,
    args: &[Value],
    opts: VmOptions<'_>,
    statics: &mut StaticStore,
    depth: usize,
    report: &mut VmReport,
) -> Option<Value> {
    // With a debugger the frame gets its own copy of the body (made when it's
    // first changed), so an edit affects this run of this frame only.
    // Running a method of a type initializes the type first (its own static
    // constructor excepted).
    if let Some(method) = method {
        let m = method.get();
        if !m.is_cctor() {
            if let Some(ty) = m.declaring_type.upgrade() {
                drop(m);
                crate::statics::ensure_init(&ty, statics, opts, depth, report);
            }
        }
    }
    let mut body = std::borrow::Cow::Borrowed(body);
    let mut emu = Emulator::with_max_stack(args.len(), body.locals.len(), body.max_stack as usize);
    emu.max_array_len = Some(opts.limits.array_len);
    for (i, a) in args.iter().enumerate() {
        emu.set_arg(i, a.clone());
    }

    let mut pc = 0usize;
    while pc < body.instructions.len() {
        // The step budget is cumulative across nested calls (`report.steps` is
        // shared), so a deep call chain can't multiply the allowance.
        report.steps += 1;
        if report.steps > opts.limits.steps {
            report.limit_hit = Some(Limit::Steps);
            return None;
        }
        if let Some(hook) = opts.host.debug {
            let mut frame = Frame {
                method,
                depth,
                pc,
                emu: &mut emu,
                body: body.to_mut(),
                statics,
            };
            match hook.step(&mut frame) {
                DebugAction::Continue => {}
                DebugAction::Jump(to) => {
                    pc = to;
                    continue;
                }
                DebugAction::Stop => {
                    report.stopped = true;
                    return None;
                }
            }
        }
        let code: &[Instruction] = &body.instructions;
        let insn = &code[pc];
        let mut ctx = Ctx {
            opts,
            statics,
            depth,
            report,
            code,
            pc,
        };
        // Dispatch through the VM's per-opcode handle when one is installed;
        // with none, every opcode uses its built-in semantics.
        let step = match opts.vm {
            None => builtin_step(insn, &mut emu, &mut ctx),
            Some(vm) => {
                vm.observe(insn);
                match vm.handle(insn.opcode) {
                    OpCodeHandle::Default => builtin_step(insn, &mut emu, &mut ctx),
                    OpCodeHandle::Handler(f) => f(insn, &mut emu, &mut ctx),
                    // A disabled opcode is unavailable in this VM: record which
                    // one and stop. The on-missing policy decides only how the
                    // explained entry surfaces it.
                    OpCodeHandle::Disabled => {
                        ctx.report.missing = Some(insn.opcode);
                        Step::Bail
                    }
                }
            }
        };
        match step {
            Step::Advance => pc += 1,
            Step::Jump(to) => pc = to,
            Step::Return(v) => return Some(v),
            Step::Bail => return None,
        }
    }
    None
}

/// Executes one instruction's default semantics over the machine state (`emu`)
/// and the run context (`ctx`), returning the [`Step`] the driver takes next.
/// This is the single opcode-semantics core shared by the concrete driver
/// ([`run`]) and, later, the abstract emulator — a `Bail` is the "couldn't
/// evaluate; abandon the run" (`None`-is-a-bail) contract.
pub fn builtin_step(insn: &Instruction, emu: &mut Emulator, ctx: &mut Ctx) -> Step {
    builtin_step_inner(insn, emu, ctx).unwrap_or(Step::Bail)
}

fn builtin_step_inner(insn: &Instruction, emu: &mut Emulator, ctx: &mut Ctx) -> Option<Step> {
    // Re-bind the context under the names the arms use, so each arm reads like
    // the original interpreter loop. A `?` or an explicit `return None` in any
    // arm becomes `Step::Bail` via `builtin_step`'s `unwrap_or`.
    let opts = ctx.opts;
    let depth = ctx.depth;
    let pc = ctx.pc;
    let code = ctx.code;
    let statics = &mut *ctx.statics;
    let report = &mut *ctx.report;
    let next = match insn.opcode {
        // Reaching `ret` is a successful completion: return the value on the
        // stack (possibly `Unknown`, e.g. for a `void` method). A `Bail` is
        // reserved strictly for "couldn't interpret" — budget, an unsupported
        // op, an unknown branch — so a caller can tell that apart from "ran,
        // produced nothing foldable", and never trusts a half-run method.
        OpCode::Ret => return Some(Step::Return(emu.peek())),
        OpCode::Br | OpCode::Br_S => target(insn)?,
        OpCode::Brtrue | OpCode::Brtrue_S => {
            if emu.pop().as_bool()? {
                target(insn)?
            } else {
                pc + 1
            }
        }
        OpCode::Brfalse | OpCode::Brfalse_S => {
            if emu.pop().as_bool()? {
                pc + 1
            } else {
                target(insn)?
            }
        }
        OpCode::Beq | OpCode::Beq_S => branch_if(emu, insn, pc, Cmp::Eq, false)?,
        OpCode::Bne_Un | OpCode::Bne_Un_S => branch_if(emu, insn, pc, Cmp::Ne, true)?,
        OpCode::Bge | OpCode::Bge_S => branch_if(emu, insn, pc, Cmp::Ge, false)?,
        OpCode::Bge_Un | OpCode::Bge_Un_S => branch_if(emu, insn, pc, Cmp::Ge, true)?,
        OpCode::Bgt | OpCode::Bgt_S => branch_if(emu, insn, pc, Cmp::Gt, false)?,
        OpCode::Bgt_Un | OpCode::Bgt_Un_S => branch_if(emu, insn, pc, Cmp::Gt, true)?,
        OpCode::Ble | OpCode::Ble_S => branch_if(emu, insn, pc, Cmp::Le, false)?,
        OpCode::Ble_Un | OpCode::Ble_Un_S => branch_if(emu, insn, pc, Cmp::Le, true)?,
        OpCode::Blt | OpCode::Blt_S => branch_if(emu, insn, pc, Cmp::Lt, false)?,
        OpCode::Blt_Un | OpCode::Blt_Un_S => branch_if(emu, insn, pc, Cmp::Lt, true)?,
        OpCode::Switch => {
            let index = emu.pop().as_i32()?;
            let labels = match &insn.operand {
                Operand::Switch(labels) => labels,
                _ => return None,
            };
            usize::try_from(index)
                .ok()
                .and_then(|i| labels.get(i))
                .map(|l| l.0)
                .unwrap_or(pc + 1)
        }
        // A runtime handle we don't model as a value; its only consumer here
        // is `InitializeArray`, which reads the field via the preceding ldtoken.
        OpCode::Ldtoken => {
            emu.push(Value::Unknown);
            pc + 1
        }
        // The address of a local, as a `LocalRef` pointer: lets `initobj`
        // zero-initialize a value-type local and lets value-type method/field
        // access reach the struct in place.
        OpCode::Ldloca | OpCode::Ldloca_S => {
            let n = match &insn.operand {
                Operand::Local(n) => *n as usize,
                _ => return None,
            };
            emu.push(Value::LocalRef(n));
            pc + 1
        }
        // `initobj T` zero-initializes the pointed-to storage. A value-type
        // local of an in-module struct becomes a fresh modeled object; other
        // targets stay as-is (a later store overwrites them, and a primitive
        // default is rarely read before assignment).
        OpCode::Initobj => {
            if let Value::LocalRef(n) = emu.pop() {
                if let Operand::Token(t) = &insn.operand {
                    if let Some(TypeDefOrRef::TypeDef(td)) = t.as_type() {
                        emu.set_local(
                            n,
                            Value::Object(Rc::new(RefCell::new(ObjectState::new(td)))),
                        );
                    }
                }
            }
            pc + 1
        }
        OpCode::Ldsfld => {
            let field = field_operand(insn)?;
            init_owner(&field, statics, opts, depth, report);
            let value = statics.get(&field);
            emu.push(value);
            pc + 1
        }
        OpCode::Stsfld => {
            let value = emu.pop();
            let field = field_operand(insn)?;
            init_owner(&field, statics, opts, depth, report);
            statics.set(&field, value);
            pc + 1
        }
        // Instance-field read/write on a modeled object (or a value-type
        // array element accessed through its `ldelema` pointer).
        OpCode::Ldfld => {
            let field = field_operand(insn)?;
            let receiver = emu.pop();
            let obj = field_receiver(receiver, &field, emu)?;
            let value = obj.borrow().load(&field);
            emu.push(value);
            pc + 1
        }
        OpCode::Stfld => {
            let field = field_operand(insn)?;
            let value = emu.pop();
            let receiver = emu.pop();
            let obj = field_receiver(receiver, &field, emu)?;
            obj.borrow_mut().store(&field, value);
            pc + 1
        }
        // `ldflda` — the address of a field, as a FieldRef pointer. Used to
        // access a value-type struct field in place or pass a field by ref.
        OpCode::Ldflda => {
            let field = field_operand(insn)?;
            let receiver = emu.pop();
            let obj = field_receiver(receiver, &field, emu)?;
            emu.push(Value::FieldRef(obj, field));
            pc + 1
        }
        // `box`/`unbox.any` are identity in our (already-unboxed) value model.
        OpCode::Box | OpCode::Unbox_Any => pc + 1,
        // `isinst T` as a type test. The emitted VM interpreter uses
        // `isinst int64` to pick its int-vs-long path, and its result feeds
        // only a `brtrue`/`brfalse` null-test (never used as a reference).
        // Model it for a known primitive target: push a non-null sentinel
        // (`I32(1)`, truthy) when the operand's concrete type IS that
        // primitive, `Null` (falsy) when it is a different known primitive,
        // `Unknown` otherwise.
        OpCode::Isinst => {
            let value = emu.pop();
            emu.push(match isinst_primitive(insn, &value) {
                Some(true) => Value::I32(1),
                Some(false) => Value::Null,
                None => Value::Unknown,
            });
            pc + 1
        }
        // `sizeof` of a generic/unmodeled type: unknown (used only on paths
        // we don't fold, e.g. the array branch of a generic decrypter).
        OpCode::Sizeof => {
            emu.push(Value::Unknown);
            pc + 1
        }
        // `newobj MemoryStream(byte[])`: wrap the byte buffer in a stream.
        OpCode::Newobj if intrinsics::is_memorystream_ctor(insn) => {
            intrinsics::newobj_stream(insn, emu)?;
            pc + 1
        }
        // `newobj DeflateStream|GZipStream(Stream, Decompress)`: fold to a
        // stream over the inflated bytes.
        #[cfg(feature = "compression")]
        OpCode::Newobj if intrinsics::is_decompress_stream_ctor(insn).is_some() => {
            let codec =
                intrinsics::is_decompress_stream_ctor(insn).unwrap_or(intrinsics::Codec::Deflate);
            intrinsics::newobj_decompress_stream(insn, emu, codec)?;
            pc + 1
        }
        // `newobj StringBuilder(..)`: a fresh modeled builder.
        OpCode::Newobj if intrinsics::is_stringbuilder_ctor(insn) => {
            intrinsics::newobj_stringbuilder(insn, emu)?;
            pc + 1
        }
        // `newobj String(char[])`: build the string from the char array.
        OpCode::Newobj if intrinsics::is_string_ctor(insn) => {
            intrinsics::newobj_string(insn, emu)?;
            pc + 1
        }
        // `newobj` of an in-module type: allocate the instance and run its
        // constructor over it. A BCL type we can't model yields an `Unknown`
        // instance (its ctor args consumed per the signature).
        OpCode::Newobj => {
            match &insn.operand {
                Operand::Token(token) if callee_method(token).is_some() => {
                    construct(insn, emu, opts, statics, depth, report)?;
                }
                _ => intrinsics::unmodeled_call(insn, emu, true, report)?,
            }
            pc + 1
        }
        OpCode::Call | OpCode::Callvirt => {
            if let Some(intr) = intrinsics::recognize(insn) {
                intrinsics::apply(intr, emu, insn, code, pc, &opts.host)?;
            } else if let Operand::Token(token) = &insn.operand {
                match callee_method(token) {
                    // An in-module method: interpret its body recursively,
                    // sharing the static store (so a cctor can run a decoder).
                    Some(method) => match invoke(&method, emu, opts, statics, depth, report) {
                        CallEval::Value(v) => emu.push(v),
                        CallEval::Void => {}
                        CallEval::Unevaluable => return None,
                    },
                    // A BCL method with no IL to interpret: consume its
                    // arguments per the signature and yield Unknown.
                    None => intrinsics::unmodeled_call(insn, emu, false, report)?,
                }
            } else {
                return None;
            }
            pc + 1
        }
        _ => {
            // Everything left goes to the emulator, which models only value,
            // array and pointer ops faithfully; for any other opcode it applies
            // just the stack effect. Reaching one here (`throw`, `leave`,
            // `castclass`, … in a body the entry gate never saw, such as a
            // callee's) must stop the run rather than continue on wrong state.
            if !opcodes::is_emulated(insn.opcode) {
                return None;
            }
            // A write through a pointer we can't resolve would be dropped.
            if opcodes::is_pointer_write(insn.opcode)
                && !matches!(
                    emu.stack.iter().rev().nth(1),
                    Some(Value::ElemRef(..) | Value::LocalRef(_) | Value::FieldRef(..))
                )
            {
                return None;
            }
            emu.emulate(insn);
            // A `newarr` past the array-length limit degrades to `Unknown` in
            // the emulator; surface it as a hard limit here so a huge-alloc
            // input is reported, not silently folded away.
            if emu.hit_array_cap {
                report.limit_hit = Some(Limit::ArrayLen);
                return None;
            }
            pc + 1
        }
    };
    // Fall-through to the next instruction is the common case; distinguish it
    // from a real jump so the driver (and overrides) can treat it cheaply.
    Some(if next == pc + 1 {
        Step::Advance
    } else {
        Step::Jump(next)
    })
}

#[derive(Clone, Copy)]
enum Cmp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

/// Evaluates a two-operand comparison branch and returns the next pc.
fn branch_if(
    emu: &mut Emulator,
    insn: &Instruction,
    pc: usize,
    cmp: Cmp,
    unsigned: bool,
) -> Option<usize> {
    let b = emu.pop();
    let a = emu.pop();
    Some(if compare(&a, &b, cmp, unsigned)? {
        target(insn)?
    } else {
        pc + 1
    })
}

fn compare(a: &Value, b: &Value, cmp: Cmp, unsigned: bool) -> Option<bool> {
    match (a, b) {
        (Value::I32(x), Value::I32(y)) => Some(cmp_int(*x as i64, *y as i64, cmp, unsigned, 32)),
        (Value::I64(x), Value::I64(y)) => Some(cmp_int(*x, *y, cmp, unsigned, 64)),
        (Value::I32(x), Value::I64(y)) => Some(cmp_int(*x as i64, *y, cmp, unsigned, 64)),
        (Value::I64(x), Value::I32(y)) => Some(cmp_int(*x, *y as i64, cmp, unsigned, 64)),
        // Float branches: the `.un` forms (`bge.un`/`bgt.un`/`ble.un`/`blt.un`)
        // are *unordered*, so a NaN operand makes them branch; the ordered forms
        // stay false on NaN (Rust's comparisons already give that). `beq`/`bne.un`
        // need no special-casing — Rust's `==`/`!=` already treat NaN as unequal.
        (Value::F64(x, _), Value::F64(y, _)) => {
            let unordered = unsigned && (x.is_nan() || y.is_nan());
            Some(match cmp {
                Cmp::Eq => x == y,
                Cmp::Ne => x != y,
                Cmp::Lt => x < y || unordered,
                Cmp::Le => x <= y || unordered,
                Cmp::Gt => x > y || unordered,
                Cmp::Ge => x >= y || unordered,
            })
        }
        _ => None,
    }
}

fn cmp_int(a: i64, b: i64, cmp: Cmp, unsigned: bool, bits: u32) -> bool {
    if unsigned {
        let (ua, ub) = if bits == 32 {
            (a as u32 as u64, b as u32 as u64)
        } else {
            (a as u64, b as u64)
        };
        match cmp {
            Cmp::Eq => ua == ub,
            Cmp::Ne => ua != ub,
            Cmp::Lt => ua < ub,
            Cmp::Le => ua <= ub,
            Cmp::Gt => ua > ub,
            Cmp::Ge => ua >= ub,
        }
    } else {
        match cmp {
            Cmp::Eq => a == b,
            Cmp::Ne => a != b,
            Cmp::Lt => a < b,
            Cmp::Le => a <= b,
            Cmp::Gt => a > b,
            Cmp::Ge => a >= b,
        }
    }
}

/// The absolute instruction index a single-target branch jumps to.
fn target(insn: &Instruction) -> Option<usize> {
    match &insn.operand {
        Operand::Target(label) => Some(label.0),
        _ => None,
    }
}

/// Whether `body` contains only opcodes the stateless interpreter can execute
/// with no observable side effects: value computation, local arrays, control
/// flow, `ret`, `ldtoken`, and calls to recognized pure intrinsics. It's what
/// [`eval`] and [`eval_with_budget`] run; a body reading or writing statics
/// needs [`is_interpretable_with_statics`].
pub fn is_interpretable(body: &MethodBody) -> bool {
    interpretable(body, false)
}

/// Like [`is_interpretable`] but also admitting static-field reads/writes
/// (`ldsfld`/`stsfld`): what the runners with a [`StaticStore`] run
/// ([`run_method`] and its variants, [`eval_with_statics`]), so whether a
/// method can be run at all.
pub fn is_interpretable_with_statics(body: &MethodBody) -> bool {
    interpretable(body, true)
}

/// For `isinst T`: `Some(true)`/`Some(false)` when `value`'s concrete type is
/// known to be / not be the primitive well-known type `T` names, else `None`
/// (unmodeled target, or an operand we can't pin down). Only primitive targets
/// are decided — enough for the VM interpreter's `isinst int64`/`double`/`single`
/// run-time type dispatch.
fn isinst_primitive(insn: &Instruction, value: &Value) -> Option<bool> {
    use hao::prelude::well_known::{SystemType, WellKnown};
    let Operand::Token(t) = &insn.operand else {
        return None;
    };
    let TypeDefOrRef::TypeRef(r) = t.as_type()? else {
        return None;
    };
    let WellKnown::System(st) = r.get().well_known()? else {
        return None;
    };
    use crate::value::FloatWidth;
    match (st, value) {
        (SystemType::Int64, Value::I64(_)) => Some(true),
        (SystemType::Int32, Value::I32(_)) => Some(true),
        (SystemType::Double, Value::F64(_, FloatWidth::R8)) => Some(true),
        (SystemType::Single, Value::F64(_, FloatWidth::R4)) => Some(true),
        // A concretely-typed numeric value that is not the named type: the VM
        // interpreter's `isinst int64`/`double`/`single` dispatch needs a
        // definite `false` here (not `None`) so the fall-through path is taken.
        (
            SystemType::Int64 | SystemType::Int32 | SystemType::Double | SystemType::Single,
            Value::I32(_) | Value::I64(_) | Value::F64(..),
        ) => Some(false),
        _ => None,
    }
}

fn interpretable(body: &MethodBody, allow_statics: bool) -> bool {
    body.exception_handlers.is_empty()
        && body.instructions.iter().all(|i| {
            opcodes::is_value(i.opcode)
                || opcodes::is_array(i.opcode)
                || opcodes::is_branch(i.opcode)
                || i.opcode == OpCode::Ret
                || i.opcode == OpCode::Ldtoken
                || matches!(
                    i.opcode,
                    OpCode::Box
                        | OpCode::Unbox_Any
                        | OpCode::Isinst
                        | OpCode::Ldloca
                        | OpCode::Ldloca_S
                        | OpCode::Initobj
                        | OpCode::Sizeof
                )
                // Instance-field access on a modeled object, of a field it
                // can name (a FieldDef, or a MemberRef on an in-module type).
                || (matches!(i.opcode, OpCode::Ldfld | OpCode::Stfld | OpCode::Ldflda)
                    && field_operand(i).is_some())
                || call_ok(i)
                || opcodes::is_pointer_read(i.opcode)
                || (allow_statics
                    && ((matches!(i.opcode, OpCode::Ldsfld | OpCode::Stsfld)
                        && field_operand(i).is_some())
                        || opcodes::is_pointer_write(i.opcode)))
        })
}

/// Whether a call-like instruction is admissible: a recognized intrinsic, a
/// modeled `MemoryStream` ctor, or — via [`call_target_ok`] — an in-module
/// callee or an unmodeled BCL call handled by the generic fallback.
fn call_ok(insn: &Instruction) -> bool {
    match insn.opcode {
        OpCode::Call | OpCode::Callvirt => {
            intrinsics::recognize(insn).is_some() || call_target_ok(insn)
        }
        OpCode::Newobj => {
            intrinsics::is_memorystream_ctor(insn)
                || intrinsics::is_stringbuilder_ctor(insn)
                || intrinsics::is_string_ctor(insn)
                || call_target_ok(insn)
        }
        _ => false,
    }
}

/// For a non-intrinsic call/`newobj` token: an in-module callee is always
/// admitted — it is recurse-interpreted when it runs (in both the stateless and
/// stateful modes), and its own interpretability, including any static access, is
/// checked there; whether the *caller* may touch statics directly (`ldsfld`/
/// `stsfld`) is a separate gate in [`interpretable`]. An unmodeled BCL callee —
/// one with a signature but no in-module body — is likewise admitted, since
/// [`intrinsics::unmodeled_call`] handles it without touching static state.
fn call_target_ok(insn: &Instruction) -> bool {
    match &insn.operand {
        Operand::Token(token) => {
            if callee_method(token).is_some() {
                true
            } else {
                token.method_sig().is_some()
            }
        }
        _ => false,
    }
}

/// The field a field instruction's operand refers to: a FieldDef, or a
/// MemberRef to a field of an in-module type, as the IL of a generic type
/// reaches its own fields (`ldfld !0 class Box`1<!T>::Value`).
fn field_operand(insn: &Instruction) -> Option<Entry<Field>> {
    match &insn.operand {
        Operand::Token(token) => field_of(token),
        _ => None,
    }
}

/// The in-module type a MemberRef's parent names: the type itself, or the
/// generic definition of an instantiation of it (`Box`1<int>`). A type of
/// another assembly isn't one: its members are modeled or left unknown.
fn member_ref_owner(
    parent: &hao::dotnet::entries::MemberRefParent,
) -> Option<Entry<hao::dotnet::entries::TypeDef>> {
    use hao::dotnet::entries::MemberRefParent;
    match parent {
        MemberRefParent::TypeDef(t) => Some(t.clone()),
        MemberRefParent::TypeSpec(spec) => match spec.get().signature.type_def_or_ref()? {
            TypeDefOrRef::TypeDef(t) => Some(t.clone()),
            _ => None,
        },
        _ => None,
    }
}

/// The FieldDef `token` names, directly or through a MemberRef on an
/// in-module type (see [`member_ref_owner`]).
fn field_of(token: &MemberToken) -> Option<Entry<Field>> {
    use hao::dotnet::signature::MemberRefSig;
    match token {
        MemberToken::Field(f) => Some(f.clone()),
        MemberToken::MemberRef(r) => {
            let r = r.get();
            if !matches!(r.signature, MemberRefSig::Field(_)) {
                return None;
            }
            let owner = member_ref_owner(&r.parent)?;
            let owner = owner.get();
            owner
                .fields
                .iter()
                .find(|f| f.get().name == r.name)
                .cloned()
        }
        _ => None,
    }
}

/// The MethodDef a MemberRef to an in-module type's method names: by name,
/// then the overload with the same parameter count and `this`.
fn method_of_ref(r: &Entry<hao::dotnet::entries::MemberRef>) -> Option<Entry<Method>> {
    use hao::dotnet::signature::MemberRefSig;
    let r = r.get();
    let MemberRefSig::Method(sig) = &r.signature else {
        return None;
    };
    let owner = member_ref_owner(&r.parent)?;
    let owner = owner.get();
    owner
        .methods
        .iter()
        .find(|m| {
            let m = m.get();
            m.name == r.name
                && m.signature.params.len() == sig.params.len()
                && m.signature.has_this() == sig.has_this()
        })
        .cloned()
}

/// The object a `ldfld`/`stfld` operates on: a modeled object, or a value-type
/// struct reached through a managed pointer (an array element, another object's
/// field, or a local). In the pointer cases the zero-initialized struct is
/// promoted to a modeled object stored back in its slot on first access, so it
/// persists and aliases like the storage it stands for (the CLR accesses such a
/// struct in place, by managed pointer). `field`'s declaring type is the struct.
fn field_receiver(receiver: Value, field: &Entry<Field>, emu: &mut Emulator) -> Option<Object> {
    match receiver {
        Value::Object(o) => Some(o),
        Value::ElemRef(arr, idx) => {
            let mut elems = arr.borrow_mut();
            let slot = elems.get_mut(idx)?;
            if let Value::Object(o) = slot {
                return Some(o.clone());
            }
            let ty = field.get().declaring_type.upgrade()?;
            let obj: Object = Rc::new(RefCell::new(ObjectState::new(ty)));
            *slot = Value::Object(obj.clone());
            Some(obj)
        }
        Value::FieldRef(obj, slot_field) => {
            let ty = field.get().declaring_type.upgrade()?;
            Some(obj.borrow_mut().field_object(&slot_field, ty))
        }
        Value::LocalRef(n) => {
            if let Value::Object(o) = emu.local(n) {
                return Some(o);
            }
            let ty = field.get().declaring_type.upgrade()?;
            let obj: Object = Rc::new(RefCell::new(ObjectState::new(ty)));
            emu.set_local(n, Value::Object(obj.clone()));
            Some(obj)
        }
        _ => None,
    }
}

/// The in-module method a call token targets, resolving a generic instantiation
/// (`MethodSpec`) to its definition. Type arguments are irrelevant here — the
/// decrypter dispatches on a numeric tag, not `typeof(T)`.
pub fn callee_method(
    token: &MemberToken,
) -> Option<hao::dotnet::entries::Entry<hao::dotnet::entries::Method>> {
    use hao::dotnet::entries::MethodDefOrRef;
    match token {
        MemberToken::Method(m) => Some(m.clone()),
        // A method of an in-module generic type, through its instantiation.
        MemberToken::MemberRef(r) => method_of_ref(r),
        MemberToken::MethodSpec(ms) => match &ms.get().method {
            MethodDefOrRef::Method(m) => Some(m.clone()),
            MethodDefOrRef::MemberRef(r) => method_of_ref(r),
        },
        _ => None,
    }
}

/// Outcome of trying to interpret a `call` to an in-module method.
enum CallEval {
    /// The callee returned this value.
    Value(Value),
    /// The callee returned void (ran for its effect on the static store).
    Void,
    /// The callee can't be interpreted — abandon the whole evaluation.
    Unevaluable,
}

/// Runs an in-module `method` recursively: pops its arguments (and receiver, for
/// an instance method) off the stack, runs its body against the shared static
/// store, and reports the result. An instance method receives its receiver as
/// argument 0, per ECMA-335.
///
/// A `callvirt` is dispatched to the method the token names, not re-resolved
/// against the receiver's concrete type — true virtual override resolution is a
/// later refinement, unneeded for the non-polymorphic calls obfuscators emit.
/// Maps an [`ExternHandler`]'s [`ExternOutcome`] onto a [`CallEval`], folding the
/// `void`/value distinction: a `Value` on a void method is discarded, and an
/// `Unknown` result pushes `Unknown` (as any unmodeled call does).
fn extern_outcome(outcome: ExternOutcome, returns_value: bool) -> CallEval {
    match outcome {
        ExternOutcome::Value(v) if returns_value => CallEval::Value(v),
        ExternOutcome::Value(_) => CallEval::Void,
        ExternOutcome::Unknown if returns_value => CallEval::Value(Value::Unknown),
        ExternOutcome::Unknown => CallEval::Void,
        ExternOutcome::Bail => CallEval::Unevaluable,
    }
}

fn invoke(
    method: &Entry<Method>,
    emu: &mut Emulator,
    opts: VmOptions<'_>,
    statics: &mut StaticStore,
    depth: usize,
    report: &mut VmReport,
) -> CallEval {
    if depth >= opts.limits.call_depth {
        report.limit_hit = Some(Limit::CallDepth);
        return CallEval::Unevaluable;
    }
    // Hold the entry borrowed and pass `&body` into `run` rather than cloning the
    // whole body on every (nested) dispatch; `run` clones lazily only under a
    // debugger. `emu`/`statics` are independent of this borrow.
    let m = method.get();
    let argc = m.signature.params.len() + usize::from(!m.is_static());
    let returns_value = !m.signature.ret.is_void();
    let Some(body) = m.body.as_ref() else {
        // No IL. A P/Invoke (`extern`) method is routed to the registered extern
        // handler if there is one; otherwise it stays unevaluable, as before.
        if let (Some(impl_map), Some(handler)) = (m.impl_map.as_ref(), opts.host.pinvoke) {
            let mut call_args = vec![Value::Unknown; argc];
            for slot in call_args.iter_mut().rev() {
                *slot = emu.pop();
            }
            let library = impl_map.scope.get().name.clone();
            let call = ExternCall {
                library: &library,
                entry_point: &impl_map.import_name,
                signature: &m.signature,
                args: &call_args,
            };
            return extern_outcome(handler.call(&call), returns_value);
        }
        return CallEval::Unevaluable;
    };

    // The arguments sit on top of the stack and the receiver beneath them, so a
    // single reverse-order pop fills `[this, params..]` (the receiver last).
    let mut call_args = vec![Value::Unknown; argc];
    for slot in call_args.iter_mut().rev() {
        *slot = emu.pop();
    }
    // A `&local` pointer is relative to the caller's frame, so it can't cross
    // into the callee as-is. A struct object in the local is shared directly
    // (the callee mutates it in place); any other local is passed through a
    // one-slot cell the callee reads and writes via `ldind`/`stind`, then
    // copied back into the local once the call returns (`ref`/`out` params).
    let mut write_back: Vec<(usize, crate::value::Array)> = Vec::new();
    for arg in &mut call_args {
        if let Value::LocalRef(n) = *arg {
            *arg = match emu.local(n) {
                obj @ Value::Object(_) => obj,
                value => {
                    let cell = match write_back.iter().find(|(local, _)| *local == n) {
                        Some((_, cell)) => cell.clone(),
                        None => {
                            let cell = Rc::new(RefCell::new(vec![value]));
                            write_back.push((n, cell.clone()));
                            cell
                        }
                    };
                    Value::ElemRef(cell, 0)
                }
            };
        }
    }
    let result = run(
        Some(method),
        body,
        &call_args,
        opts,
        statics,
        depth + 1,
        report,
    );
    for (n, cell) in write_back {
        let value = cell.borrow()[0].clone();
        emu.set_local(n, value);
    }
    match result {
        // A real bail: the method couldn't be fully interpreted, so its side
        // effects are incomplete and any result untrustworthy — abandon the whole
        // evaluation rather than silently proceed with half-applied state.
        None => CallEval::Unevaluable,
        // Reached `ret`: fold a known return value; an unknown return can't be
        // folded. A void method that completed ran purely for its side effects.
        Some(v) if returns_value => {
            if v.is_known() {
                CallEval::Value(v)
            } else {
                CallEval::Unevaluable
            }
        }
        Some(_) => CallEval::Void,
    }
}

/// Executes `newobj <ctor>` of an in-module type: allocates the instance, runs
/// its constructor over it (an instance method with the new object as `this`),
/// and pushes the constructed object. Returns `None` to abandon evaluation.
fn construct(
    insn: &Instruction,
    emu: &mut Emulator,
    opts: VmOptions<'_>,
    statics: &mut StaticStore,
    depth: usize,
    report: &mut VmReport,
) -> Option<()> {
    if depth >= opts.limits.call_depth {
        report.limit_hit = Some(Limit::CallDepth);
        return None;
    }
    let Operand::Token(token) = &insn.operand else {
        return None;
    };
    let ctor = callee_method(token)?;
    // Borrow the ctor's body for the nested `run` instead of deep-cloning it.
    let m = ctor.get();
    if m.is_static() {
        return None; // a constructor is an instance method
    }
    let body = m.body.as_ref()?;
    let nparams = m.signature.params.len();
    let ty = m.declaring_type.upgrade()?;

    let obj = Rc::new(RefCell::new(ObjectState::new(ty)));
    // The receiver is the freshly-made object (argument 0); only the declared
    // parameters are on the stack, so pop them into `call_args[1..]`.
    let mut call_args = vec![Value::Unknown; nparams + 1];
    for slot in call_args[1..].iter_mut().rev() {
        *slot = emu.pop();
    }
    call_args[0] = Value::Object(obj.clone());
    // Run the constructor over the new object. A bail means it couldn't be fully
    // interpreted, so the instance is only partially initialized — abandon rather
    // than push a half-built object whose fields would read as misleading defaults.
    run(
        Some(&ctor),
        body,
        &call_args,
        opts,
        statics,
        depth + 1,
        report,
    )?;
    emu.push(Value::Object(obj));
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::FloatWidth;
    use hao::dotnet::il::{Emitter, OpCode};
    use hao::dotnet::signature::TypeSig;

    #[test]
    fn float_unordered_branch_with_nan() {
        // return (arg0 ? arg1) ? 1 : 0, built once per comparison opcode. The
        // `.un` forms branch on a NaN operand (unordered); the ordered forms do
        // not.
        let build = |op: OpCode| {
            Emitter::build(move |e| {
                let t = e.label();
                e.ldarg(0);
                e.ldarg(1);
                e.branch(op, t);
                e.ldc_i4(0);
                e.ret();
                e.mark(t);
                e.ldc_i4(1);
                e.ret();
            })
        };
        let nan = Value::F64(f64::NAN, FloatWidth::R8);
        // bgt.un: a NaN operand is unordered -> branch taken -> 1.
        assert_eq!(
            eval(
                &build(OpCode::Bgt_Un),
                &[nan.clone(), Value::F64(1.0, FloatWidth::R8)]
            ),
            Some(Value::I32(1))
        );
        // bgt (ordered): NaN -> not greater -> not taken -> 0.
        assert_eq!(
            eval(
                &build(OpCode::Bgt),
                &[nan.clone(), Value::F64(1.0, FloatWidth::R8)]
            ),
            Some(Value::I32(0))
        );
        // bge.un likewise branches on NaN; ble.un/blt.un too.
        assert_eq!(
            eval(
                &build(OpCode::Bge_Un),
                &[nan.clone(), Value::F64(1.0, FloatWidth::R8)]
            ),
            Some(Value::I32(1))
        );
        assert_eq!(
            eval(
                &build(OpCode::Blt_Un),
                &[nan.clone(), Value::F64(1.0, FloatWidth::R8)]
            ),
            Some(Value::I32(1))
        );
        // Without a NaN, unordered and ordered agree: 2.0 > 1.0 -> taken.
        assert_eq!(
            eval(
                &build(OpCode::Bgt_Un),
                &[
                    Value::F64(2.0, FloatWidth::R8),
                    Value::F64(1.0, FloatWidth::R8)
                ]
            ),
            Some(Value::I32(1))
        );
        assert_eq!(
            eval(
                &build(OpCode::Bgt_Un),
                &[
                    Value::F64(1.0, FloatWidth::R8),
                    Value::F64(2.0, FloatWidth::R8)
                ]
            ),
            Some(Value::I32(0))
        );
    }

    #[test]
    fn evaluates_straight_line() {
        // return 6 * 7;
        let body = Emitter::build(|e| {
            e.ldc_i4(6);
            e.ldc_i4(7);
            e.op(OpCode::Mul);
            e.ret();
        });
        assert_eq!(eval(&body, &[]), Some(Value::I32(42)));
    }

    #[test]
    fn evaluates_loop() {
        // int sum = 0; for (int i = 0; i < n; i++) sum += i; return sum;  (n = arg0)
        let body = Emitter::build(|e| {
            let sum = e.declare_local(TypeSig::INT32);
            let i = e.declare_local(TypeSig::INT32);
            let head = e.label();
            let body_l = e.label();
            e.ldc_i4(0);
            e.stloc(sum);
            e.ldc_i4(0);
            e.stloc(i);
            e.branch(OpCode::Br, head);
            e.mark(body_l);
            e.ldloc(sum);
            e.ldloc(i);
            e.op(OpCode::Add);
            e.stloc(sum);
            e.ldloc(i);
            e.ldc_i4(1);
            e.op(OpCode::Add);
            e.stloc(i);
            e.mark(head);
            e.ldloc(i);
            e.ldarg(0);
            e.branch(OpCode::Blt, body_l);
            e.ldloc(sum);
            e.ret();
        });
        // sum of 0..5 = 10
        assert_eq!(eval(&body, &[Value::I32(5)]), Some(Value::I32(10)));
    }

    #[test]
    fn rejects_unknown_argument() {
        let body = Emitter::build(|e| {
            e.ldarg(0);
            e.ldc_i4(1);
            e.op(OpCode::Add);
            e.ret();
        });
        assert_eq!(eval(&body, &[Value::Unknown]), None);
    }

    #[test]
    fn budget_stops_infinite_loop() {
        // for (;;) {}  — never returns
        let body = Emitter::build(|e| {
            let head = e.label();
            e.mark(head);
            e.branch(OpCode::Br, head);
        });
        assert_eq!(eval_with_budget(&body, &[], 10_000), None);
    }

    #[test]
    fn evaluates_array() {
        use hao::dotnet::il::{Instruction, MethodBody};
        use OpCode::*;
        // int[] a = new int[2]; a[0] = 40; a[1] = 2; return a[0] + a[1];  == 42
        // Built by hand because hao has no `newarr` emitter helper; the type-token
        // operand is irrelevant to evaluation, so `simple` (no operand) suffices.
        let body = MethodBody {
            instructions: vec![
                Instruction::ldc_i4(2),
                Instruction::simple(Newarr),
                Instruction::simple(Stloc_0),
                Instruction::simple(Ldloc_0),
                Instruction::ldc_i4(0),
                Instruction::ldc_i4(40),
                Instruction::simple(Stelem_I4),
                Instruction::simple(Ldloc_0),
                Instruction::ldc_i4(1),
                Instruction::ldc_i4(2),
                Instruction::simple(Stelem_I4),
                Instruction::simple(Ldloc_0),
                Instruction::ldc_i4(0),
                Instruction::simple(Ldelem_I4),
                Instruction::simple(Ldloc_0),
                Instruction::ldc_i4(1),
                Instruction::simple(Ldelem_I4),
                Instruction::simple(Add),
                Instruction::simple(Ret),
            ],
            locals: vec![TypeSig::INT32],
            ..Default::default()
        };
        assert_eq!(eval(&body, &[]), Some(Value::I32(42)));
    }

    #[test]
    fn evaluates_initialize_array_from_field_rva() {
        // int[] a = new int[4] {10,20,30,42}; return a[3];  — the array is filled
        // from a FieldRVA blob via RuntimeHelpers.InitializeArray, as ConfuserEx
        // loads its constant buffer.
        use hao::dotnet::il::{Instruction, MethodBody, OpCode};
        use hao::prelude::well_known::{RuntimeHelpersMethod, SystemType};
        use hao::prelude::*;

        let mut module = Module::new("Init", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let int32 = module.corlib_type(SystemType::Int32).unwrap();
        let init_array = module
            .import_well_known_method(RuntimeHelpersMethod::InitializeArray)
            .unwrap();
        let holder = module.add_static_class("Init", "Holder").unwrap();
        let mut field = Field::new(
            FieldFlags::Public | FieldFlags::Static | FieldFlags::HasFieldRVA,
            "Data",
            FieldSig { ty: TypeSig::INT32 },
        );
        field.initial_value = Some(
            [10i32, 20, 30, 42]
                .iter()
                .flat_map(|v| v.to_le_bytes())
                .collect(),
        );
        let data = holder.add_field(field);

        let body = MethodBody {
            instructions: vec![
                Instruction::ldc_i4(4),
                Instruction::newarr(int32),
                Instruction::simple(OpCode::Dup),
                Instruction::ldtoken(data),
                Instruction::call(init_array),
                Instruction::ldc_i4(3),
                Instruction::simple(OpCode::Ldelem_I4),
                Instruction::simple(OpCode::Ret),
            ],
            ..Default::default()
        };
        assert_eq!(eval(&body, &[]), Some(Value::I32(42)));
    }

    #[test]
    fn evaluates_encoding_getstring() {
        // return Encoding.UTF8.GetString(new byte[]{'h','i'});  — the array comes
        // from FieldRVA, as a ConfuserEx string decrypter finalizes.
        use hao::dotnet::il::{Instruction, MethodBody, OpCode};
        use hao::prelude::well_known::{EncodingMethod, RuntimeHelpersMethod, SystemType};
        use hao::prelude::*;

        let mut module = Module::new("Enc", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let byte_ty = module.corlib_type(SystemType::Byte).unwrap();
        let init_array = module
            .import_well_known_method(RuntimeHelpersMethod::InitializeArray)
            .unwrap();
        let get_utf8 = module
            .import_well_known_method(EncodingMethod::GetUtf8)
            .unwrap();
        let get_string = module
            .import_well_known_method(EncodingMethod::GetString)
            .unwrap();
        let holder = module.add_static_class("Enc", "Holder").unwrap();
        let mut field = Field::new(
            FieldFlags::Public | FieldFlags::Static | FieldFlags::HasFieldRVA,
            "Data",
            FieldSig { ty: TypeSig::INT32 },
        );
        field.initial_value = Some(b"hi".to_vec());
        let data = holder.add_field(field);

        let body = MethodBody {
            instructions: vec![
                Instruction::call(get_utf8), // [Encoding]
                Instruction::ldc_i4(2),
                Instruction::newarr(byte_ty),     // [Encoding, array]
                Instruction::simple(OpCode::Dup), // [Encoding, array, array]
                Instruction::ldtoken(data),
                Instruction::call(init_array), // fills array -> [Encoding, array]
                Instruction::callvirt(get_string), // GetString(byte[]) -> [string]
                Instruction::simple(OpCode::Ret),
            ],
            ..Default::default()
        };
        assert_eq!(eval(&body, &[]), Some(Value::Str("hi".into())));
    }

    #[test]
    fn reads_manifest_resource_through_provider() {
        use hao::dotnet::il::{Emitter, Instruction};
        use hao::prelude::well_known::{AssemblyMethod, StreamMethod};
        use hao::prelude::*;

        struct Res;
        impl ResourceProvider for Res {
            fn resource(&self, name: &str) -> Option<Vec<u8>> {
                (name == "res").then(|| vec![7u8, 8, 9])
            }
        }

        let mut module = Module::new("R", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let get_exec = module
            .import_well_known_method(AssemblyMethod::GetExecutingAssembly)
            .unwrap();
        let get_stream = module
            .import_well_known_method(AssemblyMethod::GetManifestResourceStream)
            .unwrap();
        let read_byte = module
            .import_well_known_method(StreamMethod::ReadByte)
            .unwrap();
        let holder = module.add_static_class("R", "Holder").unwrap();
        // static int FirstByte() =>
        //     Assembly.GetExecutingAssembly().GetManifestResourceStream("res").ReadByte();
        let first_byte = holder.add_method(
            Method::public_static("FirstByte", MethodSig::new_static(TypeSig::INT32, vec![]))
                .with_body(Emitter::build(|e| {
                    e.emit(Instruction::call(get_exec));
                    e.ldstr("res");
                    e.callvirt(get_stream);
                    e.callvirt(read_byte);
                    e.ret();
                })),
        );

        // With a provider, the first resource byte is read.
        let mut statics = StaticStore::new();
        let got = run_method_with_options(
            &first_byte,
            &[],
            &mut statics,
            VmOptions {
                host: Host {
                    resources: Some(&Res),
                    ..Host::default()
                },
                ..VmOptions::default()
            },
        );
        assert_eq!(got, Some(Value::I32(7)));

        // Without one, the resource stream is `Unknown` and the read can't fold.
        let mut statics = StaticStore::new();
        assert_eq!(
            run_method_with_options(&first_byte, &[], &mut statics, VmOptions::default()),
            None
        );
    }

    #[test]
    fn static_fields_shared_across_runs() {
        use hao::dotnet::il::{Instruction, MethodBody, OpCode, Operand};
        use hao::prelude::*;

        let mut module = Module::new("St", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let holder = module.add_static_class("St", "Holder").unwrap();
        let field = holder.add_field(Field::new(
            FieldFlags::Public | FieldFlags::Static,
            "S",
            FieldSig { ty: TypeSig::INT32 },
        ));
        let tok = || Operand::Token(field.clone().into());

        // writer: S = 42;
        let writer = MethodBody {
            instructions: vec![
                Instruction::ldc_i4(42),
                Instruction::new(OpCode::Stsfld, tok()),
                Instruction::simple(OpCode::Ret),
            ],
            ..Default::default()
        };
        // reader: return S + 1;
        let reader = MethodBody {
            instructions: vec![
                Instruction::new(OpCode::Ldsfld, tok()),
                Instruction::ldc_i4(1),
                Instruction::simple(OpCode::Add),
                Instruction::simple(OpCode::Ret),
            ],
            ..Default::default()
        };

        let mut statics = StaticStore::new();
        // The general (stateless) path rejects a body touching statics; the
        // runners with a store accept it.
        assert_eq!(eval(&reader, &[]), None);
        assert!(!is_interpretable(&reader));
        assert!(is_interpretable_with_statics(&reader));
        // Exception handling stays out of both.
        let guarded = MethodBody {
            exception_handlers: vec![hao::dotnet::il::ExceptionHandler {
                kind: hao::dotnet::il::HandlerKind::Finally,
                try_start: hao::dotnet::il::Label(0),
                try_end: hao::dotnet::il::Label(1),
                handler_start: hao::dotnet::il::Label(1),
                handler_end: hao::dotnet::il::Label(2),
            }],
            ..reader.clone()
        };
        assert!(!is_interpretable_with_statics(&guarded));
        // Before the writer runs, the static is unknown.
        assert_eq!(eval_with_statics(&reader, &[], &mut statics), None);
        // Run the writer, then the reader sees 42 and folds to 43.
        eval_with_statics(&writer, &[], &mut statics);
        assert_eq!(
            eval_with_statics(&reader, &[], &mut statics),
            Some(Value::I32(43))
        );
    }

    #[test]
    fn executes_in_module_static_call() {
        // caller: return Helper(10) + 2;  Helper(x) = x * 4;  => 42
        use hao::dotnet::il::{Emitter, Instruction, MethodBody, OpCode};
        use hao::prelude::*;

        let mut module = Module::new("Calls", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let holder = module.add_static_class("Calls", "Holder").unwrap();
        let helper = holder.add_method(
            Method::public_static(
                "Helper",
                MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]),
            )
            .with_body(Emitter::build(|e| {
                e.ldarg(0);
                e.ldc_i4(4);
                e.op(OpCode::Mul);
                e.ret();
            })),
        );

        let caller = MethodBody {
            instructions: vec![
                Instruction::ldc_i4(10),
                Instruction::call(helper),
                Instruction::ldc_i4(2),
                Instruction::simple(OpCode::Add),
                Instruction::simple(OpCode::Ret),
            ],
            ..Default::default()
        };
        // An in-module call is admitted (and recurse-interpreted) in both modes:
        // the helper is pure, so the stateless `eval` folds it just like the
        // stateful path. (Only *direct* ldsfld/stsfld in the caller is gated to
        // the stateful mode — a call is not itself a static access.)
        assert_eq!(eval(&caller, &[]), Some(Value::I32(42)));
        assert_eq!(
            eval_with_statics(&caller, &[], &mut StaticStore::new()),
            Some(Value::I32(42))
        );
    }

    #[test]
    fn in_module_call_is_interpretable() {
        // Regression: the public `is_interpretable` gate must agree with the
        // runner. String-encryption rewrites every `ldstr "lit"` into
        // `ldstr "<enc>"; call Decoder(string)`, where the decoder is an
        // in-module method. The caller must still report interpretable — the
        // gate previously rejected any non-intrinsic in-module call, so an
        // obfuscated-but-runnable method showed as "not interpretable".
        use hao::dotnet::il::{Emitter, Instruction, MethodBody, OpCode};
        use hao::prelude::*;

        let mut module = Module::new("Enc", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let holder = module.add_static_class("Enc", "Strings").unwrap();
        // string Decode(string s) => s;  (shape only; the body is irrelevant to
        // the gate, which does not recurse into the callee).
        let decode = holder.add_method(
            Method::public_static(
                "Decode",
                MethodSig::new_static(TypeSig::STRING, vec![TypeSig::STRING]),
            )
            .with_body(Emitter::build(|e| {
                e.ldarg(0);
                e.ret();
            })),
        );

        // return Decode("<enc>");
        let caller = MethodBody {
            instructions: vec![
                Instruction::ldstr("<enc>"),
                Instruction::call(decode),
                Instruction::simple(OpCode::Ret),
            ],
            ..Default::default()
        };
        assert!(is_interpretable(&caller));
        // And it actually folds: the stateless `eval` follows the in-module call
        // (the identity decoder returns its argument).
        assert_eq!(eval(&caller, &[]), Some(Value::Str("<enc>".to_owned())));
    }

    #[test]
    fn handles_ldloca_initobj_sizeof() {
        // int x; x = default(int); _ = sizeof(int); x = 7; return x;  => 7
        // (default-init + sizeof are the ceremony a generic decrypter carries;
        //  they must not break interpretation.)
        use hao::dotnet::il::{Instruction, MethodBody, OpCode, Operand};
        use hao::prelude::well_known::SystemType;
        use hao::prelude::*;

        let mut module = Module::new("G", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let int32 = module.corlib_type(SystemType::Int32).unwrap();
        let body = MethodBody {
            instructions: vec![
                Instruction::new(OpCode::Ldloca_S, Operand::Local(0)),
                Instruction::new(OpCode::Initobj, Operand::Token(int32.clone().into())),
                Instruction::new(OpCode::Sizeof, Operand::Token(int32.into())),
                Instruction::simple(OpCode::Pop),
                Instruction::ldc_i4(7),
                Instruction::simple(OpCode::Stloc_0),
                Instruction::simple(OpCode::Ldloc_0),
                Instruction::simple(OpCode::Ret),
            ],
            locals: vec![TypeSig::INT32],
            ..Default::default()
        };
        assert_eq!(eval(&body, &[]), Some(Value::I32(7)));
    }

    /// Builds a `public class Box` with one `int` field, a `.ctor(int)` that
    /// stores it, and an instance `Get()` that returns it. Returns the module
    /// (kept alive) plus the ctor and getter entries.
    #[cfg(test)]
    fn make_box_class() -> (
        hao::prelude::Module,
        hao::dotnet::entries::Entry<hao::dotnet::entries::Method>,
        hao::dotnet::entries::Entry<hao::dotnet::entries::Method>,
    ) {
        use hao::dotnet::il::{Instruction, MethodBody, OpCode, Operand};
        use hao::prelude::well_known::SystemType;
        use hao::prelude::*;

        let mut module = Module::new("Obj", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let object = module.corlib_type(SystemType::Object).unwrap();
        let class = module.add_type(TypeDef::new(
            TypeAttributes::Public,
            "Obj",
            "Box",
            Some(object),
        ));
        let field = class.add_field(Field::new(
            FieldFlags::Public,
            "V",
            FieldSig { ty: TypeSig::INT32 },
        ));
        let fld = || Operand::Token(field.clone().into());

        // .ctor(int x) { this.V = x; }
        let ctor = class.add_method(
            Method::new_ctor(vec![TypeSig::INT32]).with_body(MethodBody {
                instructions: vec![
                    Instruction::simple(OpCode::Ldarg_0), // this
                    Instruction::simple(OpCode::Ldarg_1), // x
                    Instruction::new(OpCode::Stfld, fld()),
                    Instruction::simple(OpCode::Ret),
                ],
                ..Default::default()
            }),
        );
        // int Get() { return this.V; }
        let get = class.add_method(
            Method::new(
                MethodFlags::Public | MethodFlags::HideBySig,
                "Get",
                MethodSig::new_instance(TypeSig::INT32, vec![]),
            )
            .with_body(MethodBody {
                instructions: vec![
                    Instruction::simple(OpCode::Ldarg_0),
                    Instruction::new(OpCode::Ldfld, fld()),
                    Instruction::simple(OpCode::Ret),
                ],
                ..Default::default()
            }),
        );
        (module, ctor, get)
    }

    #[test]
    fn constructs_object_and_reads_field() {
        // return new Box(42).Get();  — newobj runs the ctor (stfld), callvirt
        // reads the field back.
        use hao::dotnet::il::{Instruction, MethodBody, OpCode};

        let (_module, ctor, get) = make_box_class();
        let caller = MethodBody {
            instructions: vec![
                Instruction::ldc_i4(42),
                Instruction::newobj(ctor),  // [Box]
                Instruction::callvirt(get), // [42]
                Instruction::simple(OpCode::Ret),
            ],
            ..Default::default()
        };
        // Object construction and the getter are in-module calls; both are
        // now followed in either mode (they touch no statics), so the stateless
        // `eval` folds the same value as the stateful path.
        assert_eq!(eval(&caller, &[]), Some(Value::I32(42)));
        assert_eq!(
            eval_with_statics(&caller, &[], &mut StaticStore::new()),
            Some(Value::I32(42))
        );
    }

    #[test]
    fn object_mutation_visible_through_this() {
        // A mutating instance method: Box has an Inc() that does this.V = this.V+1.
        // Box b = new Box(40); b.Inc(); b.Inc(); return b.Get();  => 42
        use hao::dotnet::il::{Instruction, MethodBody, OpCode, Operand};
        use hao::prelude::*;

        let (module, ctor, get) = make_box_class();
        // Re-open the class to add Inc(); it is the first (only) type we added.
        let class = module
            .all_types()
            .into_iter()
            .find(|t| t.get().name == "Box")
            .unwrap();
        let field = class
            .get()
            .fields
            .iter()
            .find(|f| f.get().name == "V")
            .unwrap()
            .clone();
        let fld = || Operand::Token(field.clone().into());
        let inc = class.add_method(
            Method::new(
                MethodFlags::Public | MethodFlags::HideBySig,
                "Inc",
                MethodSig::new_instance(TypeSig::VOID, vec![]),
            )
            .with_body(MethodBody {
                instructions: vec![
                    Instruction::simple(OpCode::Ldarg_0),
                    Instruction::simple(OpCode::Ldarg_0),
                    Instruction::new(OpCode::Ldfld, fld()),
                    Instruction::ldc_i4(1),
                    Instruction::simple(OpCode::Add),
                    Instruction::new(OpCode::Stfld, fld()),
                    Instruction::simple(OpCode::Ret),
                ],
                ..Default::default()
            }),
        );

        let caller = MethodBody {
            instructions: vec![
                Instruction::ldc_i4(40),
                Instruction::newobj(ctor),
                Instruction::simple(OpCode::Stloc_0),
                Instruction::simple(OpCode::Ldloc_0),
                Instruction::callvirt(inc.clone()),
                Instruction::simple(OpCode::Ldloc_0),
                Instruction::callvirt(inc),
                Instruction::simple(OpCode::Ldloc_0),
                Instruction::callvirt(get),
                Instruction::simple(OpCode::Ret),
            ],
            locals: vec![TypeSig::OBJECT],
            ..Default::default()
        };
        assert_eq!(
            eval_with_statics(&caller, &[], &mut StaticStore::new()),
            Some(Value::I32(42))
        );
    }

    #[test]
    fn writable_stream_fills_backing_array() {
        // byte[] dst = new byte[3];
        // var ms = new MemoryStream(dst, true);
        // byte[] src = { 7, 8, 9 };
        // ms.Write(src, 0, 3);     // writes land in dst, the backing array
        // return dst[1];           // => 8
        use hao::dotnet::il::{Emitter, OpCode};
        use hao::prelude::well_known::{MemoryStreamMethod, StreamMethod, SystemType};
        use hao::prelude::*;

        let mut module = Module::new("Strm", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let byte_ty = module.corlib_type(SystemType::Byte).unwrap();
        let ms_ctor = module
            .import_well_known_method(MemoryStreamMethod::NewFromArrayWritable)
            .unwrap();
        let write = module
            .import_well_known_method(StreamMethod::Write)
            .unwrap();

        let body = Emitter::build(|e| {
            let dst = e.declare_local(TypeSig::OBJECT);
            let ms = e.declare_local(TypeSig::OBJECT);
            let src = e.declare_local(TypeSig::OBJECT);
            // dst = new byte[3];
            e.ldc_i4(3);
            e.newarr(byte_ty.clone());
            e.stloc(dst);
            // ms = new MemoryStream(dst, /*writable:*/ true);
            e.ldloc(dst);
            e.ldc_i4(1);
            e.newobj(ms_ctor);
            e.stloc(ms);
            // src = new byte[3] { 7, 8, 9 };
            e.ldc_i4(3);
            e.newarr(byte_ty);
            e.stloc(src);
            for (i, v) in [(0, 7), (1, 8), (2, 9)] {
                e.ldloc(src);
                e.ldc_i4(i);
                e.ldc_i4(v);
                e.op(OpCode::Stelem_I1);
            }
            // ms.Write(src, 0, 3);
            e.ldloc(ms);
            e.ldloc(src);
            e.ldc_i4(0);
            e.ldc_i4(3);
            e.callvirt(write);
            // return dst[1];
            e.ldloc(dst);
            e.ldc_i4(1);
            e.op(OpCode::Ldelem_I1);
            e.ret();
        });
        // No statics or in-module calls: a writable MemoryStream is a modeled
        // intrinsic, so even the stateless path interprets it.
        assert_eq!(eval(&body, &[]), Some(Value::I32(8)));
    }

    #[test]
    fn value_type_array_elements_and_zero_defaults() {
        // struct Cell { int V; }
        // Cell[] a = new Cell[2];
        // a[0].V = 42;                 // ldelema + stfld: promote the element
        // return a[0].V + a[1].V;      // 42 + 0 (a[1].V is never written)
        use hao::dotnet::il::{Instruction, MethodBody, OpCode, Operand};
        use hao::prelude::well_known::SystemType;
        use hao::prelude::*;

        let mut module = Module::new("VT", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let object = module.corlib_type(SystemType::Object).unwrap();
        let cell = module.add_type(TypeDef::new(
            TypeAttributes::Public,
            "VT",
            "Cell",
            Some(object),
        ));
        let v = cell.add_field(Field::new(
            FieldFlags::Public,
            "V",
            FieldSig { ty: TypeSig::INT32 },
        ));
        let vfld = || Operand::Token(v.clone().into());

        let body = MethodBody {
            instructions: vec![
                Instruction::ldc_i4(2),
                Instruction::simple(OpCode::Newarr),
                Instruction::simple(OpCode::Stloc_0),
                // a[0].V = 42;
                Instruction::simple(OpCode::Ldloc_0),
                Instruction::ldc_i4(0),
                Instruction::simple(OpCode::Ldelema),
                Instruction::ldc_i4(42),
                Instruction::new(OpCode::Stfld, vfld()),
                // a[0].V
                Instruction::simple(OpCode::Ldloc_0),
                Instruction::ldc_i4(0),
                Instruction::simple(OpCode::Ldelema),
                Instruction::new(OpCode::Ldfld, vfld()),
                // a[1].V  (unwritten -> zero-initialized default)
                Instruction::simple(OpCode::Ldloc_0),
                Instruction::ldc_i4(1),
                Instruction::simple(OpCode::Ldelema),
                Instruction::new(OpCode::Ldfld, vfld()),
                Instruction::simple(OpCode::Add),
                Instruction::simple(OpCode::Ret),
            ],
            locals: vec![TypeSig::OBJECT],
            ..Default::default()
        };
        assert_eq!(eval(&body, &[]), Some(Value::I32(42)));
    }

    #[test]
    fn bailing_void_call_abandons_evaluation() {
        // A void callee that can't be fully interpreted must abandon the whole
        // evaluation, not be mistaken for a successful no-op — otherwise its
        // half-applied side effects would be trusted. Here `Bad(x)` branches on an
        // unknown argument (so it bails); the caller must yield None, not a value.
        use hao::dotnet::il::{Emitter, Instruction, MethodBody, OpCode};
        use hao::prelude::*;

        let mut module = Module::new("Snd", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let holder = module.add_static_class("Snd", "Holder").unwrap();
        let bad = holder.add_method(
            Method::public_static(
                "Bad",
                MethodSig::new_static(TypeSig::VOID, vec![TypeSig::INT32]),
            )
            .with_body(Emitter::build(|e| {
                let skip = e.label();
                e.ldarg(0); // unknown at the call site below
                e.branch(OpCode::Brtrue, skip); // branch on Unknown -> bail
                e.mark(skip);
                e.ret();
            })),
        );

        // int Caller(int x) { Bad(x); return 1; }
        let caller = MethodBody {
            instructions: vec![
                Instruction::simple(OpCode::Ldarg_0),
                Instruction::call(bad),
                Instruction::ldc_i4(1),
                Instruction::simple(OpCode::Ret),
            ],
            ..Default::default()
        };
        // With x unknown, Bad bails; the caller must abandon rather than return 1.
        assert_eq!(
            eval_with_statics(&caller, &[Value::Unknown], &mut StaticStore::new()),
            None
        );
        // With x known, Bad interprets cleanly and the caller folds to 1.
        assert_eq!(
            eval_with_statics(&caller, &[Value::I32(1)], &mut StaticStore::new()),
            Some(Value::I32(1))
        );
    }

    #[test]
    fn nested_struct_field_via_ldflda() {
        // struct Inner { int X; }          (value type)
        // class  Holder { Inner I; }       (I accessed in place via ldflda)
        // Holder h = new Holder(); h.I.X = 42; return h.I.X;   => 42
        use hao::dotnet::entries::TypeDefOrRef;
        use hao::dotnet::il::{Emitter, Instruction, MethodBody, OpCode, Operand};
        use hao::prelude::well_known::SystemType;
        use hao::prelude::*;

        let mut module = Module::new("Nest", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let object = module.corlib_type(SystemType::Object).unwrap();
        let valuetype = module.corlib_type(SystemType::ValueType).unwrap();

        let inner = module.add_type(TypeDef::new(
            TypeAttributes::Public,
            "Nest",
            "Inner",
            Some(valuetype),
        ));
        let x = inner.add_field(Field::new(
            FieldFlags::Public,
            "X",
            FieldSig { ty: TypeSig::INT32 },
        ));

        let holder = module.add_type(TypeDef::new(
            TypeAttributes::Public,
            "Nest",
            "Holder",
            Some(object),
        ));
        let i = holder.add_field(Field::new(
            FieldFlags::Public,
            "I",
            FieldSig {
                ty: TypeSig::value_type(TypeDefOrRef::TypeDef(inner.clone())),
            },
        ));
        let ctor = holder.add_method(Method::new_ctor(vec![]).with_body(Emitter::build(|e| {
            e.ret();
        })));
        let i_tok = || Operand::Token(i.clone().into());
        let x_tok = || Operand::Token(x.clone().into());

        let body = MethodBody {
            instructions: vec![
                Instruction::newobj(ctor),
                Instruction::simple(OpCode::Stloc_0), // h
                // h.I.X = 42;
                Instruction::simple(OpCode::Ldloc_0),
                Instruction::new(OpCode::Ldflda, i_tok()), // &h.I
                Instruction::ldc_i4(42),
                Instruction::new(OpCode::Stfld, x_tok()),
                // return h.I.X;
                Instruction::simple(OpCode::Ldloc_0),
                Instruction::new(OpCode::Ldflda, i_tok()),
                Instruction::new(OpCode::Ldfld, x_tok()),
                Instruction::simple(OpCode::Ret),
            ],
            locals: vec![TypeSig::OBJECT],
            ..Default::default()
        };
        // newobj of an in-module type runs under the stateful mode.
        assert_eq!(
            eval_with_statics(&body, &[], &mut StaticStore::new()),
            Some(Value::I32(42))
        );
    }

    #[test]
    fn math_max_min_fold() {
        // return Math.Max(3, 7) + Math.Min(3, 7);   => 7 + 3 = 10
        use hao::dotnet::il::{Emitter, Instruction, OpCode};
        use hao::prelude::well_known::MathMethod;
        use hao::prelude::*;

        let mut module = Module::new("M", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let max = module.import_well_known_method(MathMethod::MaxI32).unwrap();
        let min = module.import_well_known_method(MathMethod::MinI32).unwrap();

        let body = Emitter::build(|e| {
            e.ldc_i4(3);
            e.ldc_i4(7);
            e.emit(Instruction::call(max));
            e.ldc_i4(3);
            e.ldc_i4(7);
            e.emit(Instruction::call(min));
            e.op(OpCode::Add);
            e.ret();
        });
        assert_eq!(eval(&body, &[]), Some(Value::I32(10)));
    }

    #[test]
    fn unmodeled_call_degrades_not_bails() {
        // An unmodeled BCL call with only scalar args is consumed per its
        // signature, not a blocker: Console.WriteLine(99); return 7;   => 7
        use hao::dotnet::il::{Emitter, Instruction};
        use hao::prelude::well_known::ConsoleMethod;
        use hao::prelude::*;

        let mut module = Module::new("U", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let write_line = module
            .import_well_known_method(ConsoleMethod::WriteLineI32)
            .unwrap();
        let body = Emitter::build(|e| {
            e.ldc_i4(99);
            e.emit(Instruction::call(write_line));
            e.ldc_i4(7);
            e.ret();
        });
        assert_eq!(eval(&body, &[]), Some(Value::I32(7)));
    }

    #[test]
    fn unmodeled_call_with_ref_arg_bails() {
        // An unmodeled call that takes a tracked array could mutate it, so the
        // evaluation must abandon rather than trust stale state. `Buffer.ByteLength`
        // isn't modeled and takes an array:
        // int[] a = new int[1]; Buffer.ByteLength(a); return 5;
        use hao::dotnet::il::{Emitter, Instruction, OpCode};
        use hao::prelude::well_known::BufferMethod;
        use hao::prelude::*;

        let mut module = Module::new("U", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let byte_length = module
            .import_well_known_method(BufferMethod::ByteLength)
            .unwrap();
        let body = Emitter::build(|e| {
            let a = e.declare_local(TypeSig::OBJECT);
            e.ldc_i4(1);
            e.emit(Instruction::simple(OpCode::Newarr)); // a = new int[1]
            e.stloc(a);
            e.ldloc(a);
            e.emit(Instruction::call(byte_length)); // unmodeled, touches the array
            e.op(OpCode::Pop);
            e.ldc_i4(5);
            e.ret();
        });
        assert_eq!(eval(&body, &[]), None);
    }

    #[test]
    fn block_copy_moves_bytes() {
        // byte[] src = { 1, 2, 3, 4 }; byte[] dst = new byte[4];
        // Buffer.BlockCopy(src, 1, dst, 0, 2);   // dst = { 2, 3, 0, 0 }
        // return dst[0] * 10 + dst[1];           // => 23
        use hao::dotnet::il::{Emitter, Instruction, OpCode};
        use hao::prelude::well_known::BufferMethod;
        use hao::prelude::*;

        let mut module = Module::new("BC", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let block_copy = module
            .import_well_known_method(BufferMethod::BlockCopy)
            .unwrap();
        let body = Emitter::build(|e| {
            let src = e.declare_local(TypeSig::OBJECT);
            let dst = e.declare_local(TypeSig::OBJECT);
            e.ldc_i4(4);
            e.emit(Instruction::simple(OpCode::Newarr));
            e.stloc(src);
            for (i, v) in [(0, 1), (1, 2), (2, 3), (3, 4)] {
                e.ldloc(src);
                e.ldc_i4(i);
                e.ldc_i4(v);
                e.op(OpCode::Stelem_I1);
            }
            e.ldc_i4(4);
            e.emit(Instruction::simple(OpCode::Newarr));
            e.stloc(dst);
            // Buffer.BlockCopy(src, 1, dst, 0, 2)
            e.ldloc(src);
            e.ldc_i4(1);
            e.ldloc(dst);
            e.ldc_i4(0);
            e.ldc_i4(2);
            e.emit(Instruction::call(block_copy));
            // dst[0] * 10 + dst[1]
            e.ldloc(dst);
            e.ldc_i4(0);
            e.op(OpCode::Ldelem_I1);
            e.ldc_i4(10);
            e.op(OpCode::Mul);
            e.ldloc(dst);
            e.ldc_i4(1);
            e.op(OpCode::Ldelem_I1);
            e.op(OpCode::Add);
            e.ret();
        });
        assert_eq!(eval(&body, &[]), Some(Value::I32(23)));
    }

    #[test]
    fn value_type_local_default_and_byref_mutation() {
        // struct Counter { int N; void Bump() { N = N + 1; } }
        // Counter c = default(Counter);   // ldloca; initobj
        // c.Bump(); c.Bump();             // ldloca; call  (by-ref this)
        // return c.N;                     // => 2
        use hao::dotnet::entries::TypeDefOrRef;
        use hao::dotnet::il::{Instruction, MethodBody, OpCode, Operand};
        use hao::prelude::well_known::SystemType;
        use hao::prelude::*;

        let mut module = Module::new("VL", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let valuetype = module.corlib_type(SystemType::ValueType).unwrap();
        let counter = module.add_type(TypeDef::new(
            TypeAttributes::Public,
            "VL",
            "Counter",
            Some(valuetype),
        ));
        let n = counter.add_field(Field::new(
            FieldFlags::Public,
            "N",
            FieldSig { ty: TypeSig::INT32 },
        ));
        let n_tok = || Operand::Token(n.clone().into());
        let bump = counter.add_method(
            Method::new(
                MethodFlags::Public | MethodFlags::HideBySig,
                "Bump",
                MethodSig::new_instance(TypeSig::VOID, vec![]),
            )
            .with_body(MethodBody {
                instructions: vec![
                    Instruction::simple(OpCode::Ldarg_0), // this (for stfld)
                    Instruction::simple(OpCode::Ldarg_0),
                    Instruction::new(OpCode::Ldfld, n_tok()), // this.N
                    Instruction::ldc_i4(1),
                    Instruction::simple(OpCode::Add),
                    Instruction::new(OpCode::Stfld, n_tok()), // this.N = this.N + 1
                    Instruction::simple(OpCode::Ret),
                ],
                ..Default::default()
            }),
        );

        let caller = MethodBody {
            instructions: vec![
                Instruction::new(OpCode::Ldloca_S, Operand::Local(0)),
                Instruction::new(OpCode::Initobj, Operand::Token(counter.clone().into())),
                Instruction::new(OpCode::Ldloca_S, Operand::Local(0)),
                Instruction::call(bump.clone()),
                Instruction::new(OpCode::Ldloca_S, Operand::Local(0)),
                Instruction::call(bump),
                Instruction::new(OpCode::Ldloca_S, Operand::Local(0)),
                Instruction::new(OpCode::Ldfld, n_tok()),
                Instruction::simple(OpCode::Ret),
            ],
            locals: vec![TypeSig::value_type(TypeDefOrRef::TypeDef(counter))],
            ..Default::default()
        };
        // In-module (instance) calls run in the stateful mode.
        assert_eq!(
            eval_with_statics(&caller, &[], &mut StaticStore::new()),
            Some(Value::I32(2))
        );
    }

    #[test]
    fn run_method_on_a_built_object() {
        // class Box { int V; int Get() => this.V; }
        // Build a Box{V=42} with ObjectBuilder, run Get on it from its Method entry.
        use crate::ObjectBuilder;
        use hao::dotnet::il::{Instruction, MethodBody, OpCode, Operand};
        use hao::prelude::well_known::SystemType;
        use hao::prelude::*;

        let mut module = Module::new("B", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let object = module.corlib_type(SystemType::Object).unwrap();
        let class = module.add_type(TypeDef::new(
            TypeAttributes::Public,
            "B",
            "Box",
            Some(object),
        ));
        let v = class.add_field(Field::new(
            FieldFlags::Public,
            "V",
            FieldSig { ty: TypeSig::INT32 },
        ));
        let get = class.add_method(
            Method::new(
                MethodFlags::Public | MethodFlags::HideBySig,
                "Get",
                MethodSig::new_instance(TypeSig::INT32, vec![]),
            )
            .with_body(MethodBody {
                instructions: vec![
                    Instruction::simple(OpCode::Ldarg_0),
                    Instruction::new(OpCode::Ldfld, Operand::Token(v.clone().into())),
                    Instruction::simple(OpCode::Ret),
                ],
                ..Default::default()
            }),
        );

        let this = ObjectBuilder::new(class)
            .field_named("V", Value::I32(42))
            .expect("Box has field V")
            .build();
        assert_eq!(run_method(&get, &[this]), Some(Value::I32(42)));
    }

    #[test]
    fn members_of_a_generic_type_through_its_instantiation() {
        // class Box<T> { T Value; T Get() => this.Value; }
        // Inside Box<T>, IL names its own members through a MemberRef on
        // Box`1<!0> (a TypeSpec), not the FieldDef / MethodDef: ldfld and calls
        // must follow it to the definition.
        use crate::ObjectBuilder;
        use hao::dotnet::entries::{MemberRef, MemberRefParent, TypeSpec};
        use hao::dotnet::il::{Instruction, MethodBody, OpCode, Operand};
        use hao::dotnet::signature::MemberRefSig;
        use hao::prelude::well_known::SystemType;
        use hao::prelude::*;

        let mut module = Module::new("G", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let object = module.corlib_type(SystemType::Object).unwrap();
        let class = module.add_type(TypeDef::new(
            TypeAttributes::Public,
            "G",
            "Box`1",
            Some(object),
        ));
        class.add_field(Field::new(
            FieldFlags::Public,
            "Value",
            FieldSig {
                ty: TypeSig::Var(0),
            },
        ));
        let open = Entry::new(TypeSpec {
            signature: TypeSig::generic_class(
                TypeDefOrRef::TypeDef(class.clone()),
                vec![TypeSig::Var(0)],
            ),
            custom_attributes: Vec::new(),
        });
        let value_ref = Entry::new(MemberRef {
            parent: MemberRefParent::TypeSpec(open),
            name: "Value".into(),
            signature: MemberRefSig::Field(FieldSig {
                ty: TypeSig::Var(0),
            }),
            custom_attributes: Vec::new(),
        });
        let get = class.add_method(
            Method::new(
                MethodFlags::Public | MethodFlags::HideBySig,
                "Get",
                MethodSig::new_instance(TypeSig::Var(0), vec![]),
            )
            .with_body(MethodBody {
                instructions: vec![
                    Instruction::simple(OpCode::Ldarg_0),
                    Instruction::new(OpCode::Ldfld, Operand::Token(value_ref.into())),
                    Instruction::simple(OpCode::Ret),
                ],
                ..Default::default()
            }),
        );
        let this = || {
            ObjectBuilder::new(class.clone())
                .field_named("Value", Value::I32(10))
                .expect("Box has Value")
                .build()
        };
        assert_eq!(
            run_method_explained(&get, &[this()]).unwrap(),
            Value::I32(10)
        );

        // static int Twice(Box<int> b) => b.Get() + b.Get();  calls through
        // a MemberRef on Box`1<int>.
        let closed = Entry::new(TypeSpec {
            signature: TypeSig::generic_class(
                TypeDefOrRef::TypeDef(class.clone()),
                vec![TypeSig::INT32],
            ),
            custom_attributes: Vec::new(),
        });
        let get_ref = Entry::new(MemberRef {
            parent: MemberRefParent::TypeSpec(closed.clone()),
            name: "Get".into(),
            signature: MemberRefSig::Method(MethodSig::new_instance(TypeSig::Var(0), vec![])),
            custom_attributes: Vec::new(),
        });
        let twice = class.add_method(
            Method::new(
                MethodFlags::Public | MethodFlags::Static,
                "Twice",
                MethodSig::new_static(
                    TypeSig::INT32,
                    vec![TypeSig::GenericInst {
                        generic: Box::new(TypeSig::Class(TypeDefOrRef::TypeDef(class.clone()))),
                        args: vec![TypeSig::INT32],
                    }],
                ),
            )
            .with_body(MethodBody {
                instructions: vec![
                    Instruction::simple(OpCode::Ldarg_0),
                    Instruction::new(OpCode::Callvirt, Operand::Token(get_ref.clone().into())),
                    Instruction::simple(OpCode::Ldarg_0),
                    Instruction::new(OpCode::Callvirt, Operand::Token(get_ref.into())),
                    Instruction::simple(OpCode::Add),
                    Instruction::simple(OpCode::Ret),
                ],
                ..Default::default()
            }),
        );
        assert_eq!(
            run_method_explained(&twice, &[this()]).unwrap(),
            Value::I32(20)
        );

        // A field of a type from elsewhere (a TypeRef parent) isn't one it can
        // read: not interpretable, rather than failing as it runs.
        let elsewhere = module.corlib_type(SystemType::String).unwrap();
        let foreign = Entry::new(MemberRef {
            parent: match elsewhere {
                TypeDefOrRef::TypeRef(r) => MemberRefParent::TypeRef(r),
                _ => unreachable!("corlib types are references"),
            },
            name: "Empty".into(),
            signature: MemberRefSig::Field(FieldSig {
                ty: TypeSig::STRING,
            }),
            custom_attributes: Vec::new(),
        });
        let body = MethodBody {
            instructions: vec![
                Instruction::simple(OpCode::Ldarg_0),
                Instruction::new(OpCode::Ldfld, Operand::Token(foreign.into())),
                Instruction::simple(OpCode::Ret),
            ],
            ..Default::default()
        };
        assert!(!is_interpretable(&body));
    }

    #[test]
    fn string_ops_fold() {
        // return ("foo" + "bar").Substring(1, 3).ToUpper();   => "OOB"
        // Exercises name-collapsed overloads: Concat/Substring are chosen by the
        // call's parameter count, not the (first-declared) well-known variant.
        use hao::dotnet::il::Emitter;
        use hao::prelude::well_known::StringMethod;
        use hao::prelude::*;

        let mut module = Module::new("S", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let concat = module
            .import_well_known_method(StringMethod::Concat2)
            .unwrap();
        let substring = module
            .import_well_known_method(StringMethod::SubstringLen)
            .unwrap();
        let to_upper = module
            .import_well_known_method(StringMethod::ToUpper)
            .unwrap();

        let body = Emitter::build(|e| {
            e.ldstr("foo");
            e.ldstr("bar");
            e.call(concat); // "foobar"
            e.ldc_i4(1);
            e.ldc_i4(3);
            e.call(substring); // "oob"
            e.call(to_upper); // "OOB"
            e.ret();
        });
        assert_eq!(eval(&body, &[]), Some(Value::Str("OOB".into())));
    }

    #[test]
    fn math_double_ops_fold() {
        // return Math.Pow(x, y);  with x=2, y=10  => 1024.0
        use hao::dotnet::il::Emitter;
        use hao::prelude::well_known::MathMethod;
        use hao::prelude::*;

        let mut module = Module::new("M", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let pow = module.import_well_known_method(MathMethod::Pow).unwrap();
        let body = Emitter::build(|e| {
            e.ldarg(0);
            e.ldarg(1);
            e.call(pow);
            e.ret();
        });
        assert_eq!(
            eval(
                &body,
                &[
                    Value::F64(2.0, FloatWidth::R8),
                    Value::F64(10.0, FloatWidth::R8)
                ]
            ),
            Some(Value::F64(1024.0, FloatWidth::R8))
        );
    }

    #[test]
    fn bitconverter_round_trips() {
        // return BitConverter.ToInt32(BitConverter.GetBytes(0x04030201), 0);
        // GetBytes gives the little-endian bytes {1,2,3,4}; ToInt32 reads them back.
        use hao::dotnet::il::Emitter;
        use hao::prelude::well_known::BitConverterMethod;
        use hao::prelude::*;

        let mut module = Module::new("BCv", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let get_bytes = module
            .import_well_known_method(BitConverterMethod::GetBytesI32)
            .unwrap();
        let to_i32 = module
            .import_well_known_method(BitConverterMethod::ToInt32)
            .unwrap();
        let body = Emitter::build(|e| {
            e.ldc_i4(0x04030201);
            e.call(get_bytes); // byte[]{1,2,3,4}
            e.ldc_i4(0);
            e.call(to_i32); // 0x04030201
            e.ret();
        });
        assert_eq!(eval(&body, &[]), Some(Value::I32(0x04030201)));
    }

    #[test]
    fn convert_parses_string() {
        // return Convert.ToInt32("123");   => 123
        use hao::dotnet::il::Emitter;
        use hao::prelude::well_known::ConvertMethod;
        use hao::prelude::*;

        let mut module = Module::new("Cv", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let to_i32 = module
            .import_well_known_method(ConvertMethod::ToInt32Str)
            .unwrap();
        let body = Emitter::build(|e| {
            e.ldstr("123");
            e.call(to_i32);
            e.ret();
        });
        assert_eq!(eval(&body, &[]), Some(Value::I32(123)));
    }

    #[test]
    fn string_builder_appends_and_renders() {
        // return new StringBuilder("a").Append("b").Append(42).Append('!').ToString();
        // => "ab42!"  — exercises the fluent (same-object) return, and the
        // Append(string)/Append(int)/Append(char) overloads, which collapse by
        // name and are disambiguated by operand/param type.
        use hao::dotnet::il::Emitter;
        use hao::prelude::well_known::StringBuilderMethod as Sb;
        use hao::prelude::*;

        let mut module = Module::new("SB", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let new_str = module.import_well_known_method(Sb::NewStr).unwrap();
        let append_str = module.import_well_known_method(Sb::AppendStr).unwrap();
        let append_i32 = module.import_well_known_method(Sb::AppendI32).unwrap();
        let append_char = module.import_well_known_method(Sb::AppendChar).unwrap();
        let to_string = module.import_well_known_method(Sb::ToString).unwrap();

        let body = Emitter::build(|e| {
            e.ldstr("a");
            e.newobj(new_str); // [sb]
            e.ldstr("b");
            e.callvirt(append_str); // [sb]
            e.ldc_i4(42);
            e.callvirt(append_i32); // [sb]
            e.ldc_i4('!' as i32);
            e.callvirt(append_char); // [sb]
            e.callvirt(to_string); // [string]
            e.ret();
        });
        assert_eq!(eval(&body, &[]), Some(Value::Str("ab42!".into())));
    }

    /// A [`FileIo`] serving one fixed path, for the gated-IO tests.
    struct OneFile {
        path: &'static str,
        data: &'static [u8],
    }
    impl FileIo for OneFile {
        fn read(&self, path: &str) -> Option<Vec<u8>> {
            (path == self.path).then(|| self.data.to_vec())
        }
    }

    #[test]
    fn file_read_is_gated_by_the_io_handler() {
        // A static method: int First() => File.ReadAllBytes("asset.bin")[0];
        use hao::dotnet::il::{Emitter, OpCode};
        use hao::prelude::well_known::FileMethod;
        use hao::prelude::*;

        let mut module = Module::new("F", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let read_all_bytes = module
            .import_well_known_method(FileMethod::ReadAllBytes)
            .unwrap();
        let holder = module.add_static_class("F", "Holder").unwrap();
        let first = holder.add_method(
            Method::public_static("First", MethodSig::new_static(TypeSig::INT32, vec![]))
                .with_body(Emitter::build(|e| {
                    e.ldstr("asset.bin");
                    e.call(read_all_bytes);
                    e.ldc_i4(0);
                    e.op(OpCode::Ldelem_I1);
                    e.ret();
                })),
        );

        let io = OneFile {
            path: "asset.bin",
            data: &[42, 7, 7],
        };
        // With a handler installed, the real bytes flow through: dst[0] == 42.
        assert_eq!(
            run_method_with_options(
                &first,
                &[],
                &mut StaticStore::new(),
                VmOptions {
                    host: Host {
                        io: Some(&io),
                        ..Host::default()
                    },
                    ..VmOptions::default()
                },
            ),
            Some(Value::I32(42))
        );
        // Sandboxed (the default, io: None): the read yields Unknown, so indexing
        // it is unknown and the fold abandons — no filesystem is ever touched.
        assert_eq!(run_method(&first, &[]), None);
    }

    #[test]
    fn file_read_all_text_decodes() {
        // string Load() => File.ReadAllText("note.txt");
        use hao::dotnet::il::Emitter;
        use hao::prelude::well_known::FileMethod;
        use hao::prelude::*;

        let mut module = Module::new("FT", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let read_all_text = module
            .import_well_known_method(FileMethod::ReadAllText)
            .unwrap();
        let holder = module.add_static_class("FT", "Holder").unwrap();
        let load = holder.add_method(
            Method::public_static("Load", MethodSig::new_static(TypeSig::STRING, vec![]))
                .with_body(Emitter::build(|e| {
                    e.ldstr("note.txt");
                    e.call(read_all_text);
                    e.ret();
                })),
        );

        let io = OneFile {
            path: "note.txt",
            data: b"hello",
        };
        assert_eq!(
            run_method_with_options(
                &load,
                &[],
                &mut StaticStore::new(),
                VmOptions {
                    host: Host {
                        io: Some(&io),
                        ..Host::default()
                    },
                    ..VmOptions::default()
                },
            ),
            Some(Value::Str("hello".into()))
        );
    }

    #[test]
    fn string_builder_insert_then_object_tostring() {
        use hao::dotnet::il::{Instruction, MethodBody, OpCode};
        use hao::prelude::well_known::{ObjectMethod, StringBuilderMethod};
        use hao::prelude::*;

        let mut module = Module::new("Sb", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let new_str = module
            .import_well_known_method(StringBuilderMethod::NewStr)
            .unwrap();
        let insert = module
            .import_well_known_method(StringBuilderMethod::InsertStr)
            .unwrap();
        // The virtual `Object.ToString()` must devirtualize onto the builder.
        let to_string = module
            .import_well_known_method(ObjectMethod::ToString)
            .unwrap();

        // var sb = new StringBuilder("dmg"); sb.Insert(0, "[x]"); return sb.ToString();
        let body = MethodBody {
            instructions: vec![
                Instruction::ldstr("dmg"),
                Instruction::newobj(new_str),     // [sb]
                Instruction::ldc_i4(0),           // [sb, 0]
                Instruction::ldstr("[x]"),        // [sb, 0, "[x]"]
                Instruction::callvirt(insert),    // [sb]  (Insert returns the builder)
                Instruction::callvirt(to_string), // [string]
                Instruction::simple(OpCode::Ret),
            ],
            ..Default::default()
        };
        assert_eq!(eval(&body, &[]), Some(Value::Str("[x]dmg".into())));
    }

    #[test]
    fn string_equality_operators() {
        use hao::dotnet::il::{Instruction, MethodBody, OpCode};
        use hao::prelude::well_known::StringMethod;
        use hao::prelude::*;

        let mut module = Module::new("Eq", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let eq = module
            .import_well_known_method(StringMethod::OpEquality)
            .unwrap();
        let ne = module
            .import_well_known_method(StringMethod::OpInequality)
            .unwrap();
        let call = |tok, a: &str, b: &str| MethodBody {
            instructions: vec![
                Instruction::ldstr(a),
                Instruction::ldstr(b),
                Instruction::call(tok),
                Instruction::simple(OpCode::Ret),
            ],
            ..Default::default()
        };
        assert_eq!(eval(&call(eq.clone(), "a", "a"), &[]), Some(Value::I32(1)));
        assert_eq!(eval(&call(eq, "a", "b"), &[]), Some(Value::I32(0)));
        assert_eq!(eval(&call(ne, "a", "b"), &[]), Some(Value::I32(1)));
    }

    #[test]
    fn int32_tostring() {
        use hao::dotnet::signature::TypeSig;
        use hao::prelude::well_known::Int32Method;
        use hao::prelude::*;

        let mut module = Module::new("I", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let to_string = module
            .import_well_known_method(Int32Method::ToString)
            .unwrap();
        // int x = 42; return x.ToString();  (value-type instance call via &x)
        let body = Emitter::build(|e| {
            let x = e.declare_local(TypeSig::INT32);
            e.ldc_i4(42);
            e.stloc(x);
            e.ldloca(x);
            e.call(to_string);
            e.ret();
        });
        assert_eq!(eval(&body, &[]), Some(Value::Str("42".into())));
    }

    #[test]
    fn enum_has_flag() {
        use hao::dotnet::il::{Instruction, MethodBody, OpCode};
        use hao::prelude::well_known::EnumMethod;
        use hao::prelude::*;

        let mut module = Module::new("En", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let has_flag = module
            .import_well_known_method(EnumMethod::HasFlag)
            .unwrap();
        // (6).HasFlag(flag): set bit 1 and 2 -> HasFlag(2) true, HasFlag(1) false.
        let call = |flag: i32| MethodBody {
            instructions: vec![
                Instruction::ldc_i4(6),
                Instruction::ldc_i4(flag),
                Instruction::callvirt(has_flag.clone()),
                Instruction::simple(OpCode::Ret),
            ],
            ..Default::default()
        };
        assert_eq!(eval(&call(2), &[]), Some(Value::I32(1)));
        assert_eq!(eval(&call(1), &[]), Some(Value::I32(0)));
    }

    #[test]
    fn iterates_a_generic_enumerable() {
        // A generic end-to-end check: int Sum(IEnumerable<int> xs) summed with a
        // hand-built manual loop (foreach's try/finally would make it
        // uninterpretable). Exercises generic-method resolution (the well-known
        // IEnumerable<T>/IEnumerator<T> interfaces) and the VM's enumerator model.
        //   var e = xs.GetEnumerator(); int s = 0;
        //   while (e.MoveNext()) s += e.Current;
        //   return s;
        use hao::dotnet::il::{Emitter, OpCode};
        use hao::prelude::well_known::{IEnumerableTMethod, IEnumeratorTMethod};
        use hao::prelude::*;
        use std::cell::RefCell;
        use std::rc::Rc;

        let mut module = Module::new("It", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let get_enum = module
            .import_well_known_method(IEnumerableTMethod::GetEnumerator)
            .unwrap();
        let move_next = module
            .import_well_known_method(IEnumeratorTMethod::MoveNext)
            .unwrap();
        let get_current = module
            .import_well_known_method(IEnumeratorTMethod::GetCurrent)
            .unwrap();

        let holder = module.add_static_class("It", "Holder").unwrap();
        let sum = holder.add_method(
            Method::public_static(
                "Sum",
                MethodSig::new_static(TypeSig::INT32, vec![TypeSig::OBJECT]),
            )
            .with_body(Emitter::build(|e| {
                let it = e.declare_local(TypeSig::OBJECT); // the enumerator
                let s = e.declare_local(TypeSig::INT32);
                let body = e.label();
                let check = e.label();
                e.ldarg(0);
                e.callvirt(get_enum); // e = xs.GetEnumerator()
                e.stloc(it);
                e.ldc_i4(0);
                e.stloc(s);
                e.branch(OpCode::Br, check);
                e.mark(body);
                e.ldloc(s);
                e.ldloc(it);
                e.callvirt(get_current); // e.Current
                e.op(OpCode::Add);
                e.stloc(s);
                e.mark(check);
                e.ldloc(it);
                e.callvirt(move_next); // e.MoveNext()
                e.branch(OpCode::Brtrue, body);
                e.ldloc(s);
                e.ret();
            })),
        );

        let xs = Value::Array(Rc::new(RefCell::new(vec![
            Value::I32(1),
            Value::I32(2),
            Value::I32(3),
        ])));
        assert_eq!(run_method(&sum, &[xs]), Some(Value::I32(6)));
    }

    #[test]
    fn iterates_an_instantiated_generic_enumerable() {
        // Like the above, but the calls are imported in their *instantiated* form
        // (IEnumerable<int>/IEnumerator<int> — TypeSpec parents), the shape real
        // compiled IL emits, via `import_well_known_method_generic`.
        use hao::dotnet::il::{Emitter, OpCode};
        use hao::prelude::well_known::{IEnumerableTMethod, IEnumeratorTMethod};
        use hao::prelude::*;
        use std::cell::RefCell;
        use std::rc::Rc;

        let mut module = Module::new("It2", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let int = [TypeSig::INT32];
        let get_enum = module
            .import_well_known_method_generic(IEnumerableTMethod::GetEnumerator, &int, &[])
            .unwrap();
        let move_next = module
            .import_well_known_method_generic(IEnumeratorTMethod::MoveNext, &int, &[])
            .unwrap();
        let get_current = module
            .import_well_known_method_generic(IEnumeratorTMethod::GetCurrent, &int, &[])
            .unwrap();

        let holder = module.add_static_class("It2", "Holder").unwrap();
        let sum = holder.add_method(
            Method::public_static(
                "Sum",
                MethodSig::new_static(TypeSig::INT32, vec![TypeSig::OBJECT]),
            )
            .with_body(Emitter::build(|e| {
                let it = e.declare_local(TypeSig::OBJECT);
                let s = e.declare_local(TypeSig::INT32);
                let body = e.label();
                let check = e.label();
                e.ldarg(0);
                e.callvirt(get_enum);
                e.stloc(it);
                e.ldc_i4(0);
                e.stloc(s);
                e.branch(OpCode::Br, check);
                e.mark(body);
                e.ldloc(s);
                e.ldloc(it);
                e.callvirt(get_current);
                e.op(OpCode::Add);
                e.stloc(s);
                e.mark(check);
                e.ldloc(it);
                e.callvirt(move_next);
                e.branch(OpCode::Brtrue, body);
                e.ldloc(s);
                e.ret();
            })),
        );

        let xs = Value::Array(Rc::new(RefCell::new(vec![
            Value::I32(10),
            Value::I32(20),
            Value::I32(12),
        ])));
        assert_eq!(run_method(&sum, &[xs]), Some(Value::I32(42)));
    }

    #[test]
    fn string_from_char_array_round_trips() {
        // return new string("AB".ToCharArray());  => "AB"  — the ToCharArray and
        // `new String(char[])` intrinsics string decrypters are built on.
        use hao::dotnet::il::Emitter;
        use hao::prelude::well_known::StringMethod;
        use hao::prelude::*;

        let mut module = Module::new("S", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let to_chars = module
            .import_well_known_method(StringMethod::ToCharArray)
            .unwrap();
        let to_chars_range = module
            .import_well_known_method(StringMethod::ToCharArrayRange)
            .unwrap();
        let new_str = module
            .import_well_known_method(StringMethod::NewChars)
            .unwrap();

        let body = Emitter::build(|e| {
            e.ldstr("AB");
            e.callvirt(to_chars);
            e.newobj(new_str.clone());
            e.ret();
        });
        assert_eq!(eval(&body, &[]), Some(Value::Str("AB".into())));

        // new string("ABCD".ToCharArray(1, 2))  => "BC"
        let body = Emitter::build(|e| {
            e.ldstr("ABCD");
            e.ldc_i4(1);
            e.ldc_i4(2);
            e.callvirt(to_chars_range);
            e.newobj(new_str);
            e.ret();
        });
        assert_eq!(eval(&body, &[]), Some(Value::Str("BC".into())));
    }
}
