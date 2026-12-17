//! Run configuration: execution limits, host capabilities and the options bundle.

use super::*;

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

/// The environment a run sees: the values of environment-dependent BCL members
/// such as `Environment.ProcessorCount`. A run always has one ([`Host::env`]);
/// every method has a fixed default, so an embedder overrides only the values
/// it wants to control.
pub trait EnvProvider {
    /// The value of `System.Environment.ProcessorCount`.
    fn processor_count(&self) -> i32 {
        1
    }

    /// The value of `System.Environment.NewLine`, which `StringBuilder.AppendLine`
    /// also writes: `"\n"` by default, as on Linux and macOS; `"\r\n"` on Windows.
    fn new_line(&self) -> String {
        "\n".to_owned()
    }
}

/// The environment [`Host::default`] uses: every [`EnvProvider`] default.
#[derive(Clone, Copy, Debug, Default)]
pub struct DefaultEnv;

impl EnvProvider for DefaultEnv {}

static DEFAULT_ENV: DefaultEnv = DefaultEnv;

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
#[derive(Clone, Copy)]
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
    /// The environment the run sees. The default, [`DefaultEnv`], reports fixed
    /// values (one processor); supply another to control them.
    pub env: &'a dyn EnvProvider,
    /// A debugger, or `None` (the default): sees every instruction before it
    /// executes and can change the frame, jump, or stop (see [`DebugHook`]).
    pub debug: Option<&'a dyn DebugHook>,
    /// The native-call host, or `None` (the default). When `None`, a `call` to a
    /// P/Invoke (`extern`) method is unevaluable (as before this hook); set it to
    /// resolve such calls with canned values or a real native library — see
    /// [`ExternHandler`].
    pub pinvoke: Option<&'a dyn ExternHandler>,
}

impl Default for Host<'_> {
    fn default() -> Self {
        Self {
            io: None,
            resources: None,
            env: &DEFAULT_ENV,
            debug: None,
            pinvoke: None,
        }
    }
}

impl std::fmt::Debug for Host<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Host")
            .field("io", &self.io.is_some())
            .field("resources", &self.resources.is_some())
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
