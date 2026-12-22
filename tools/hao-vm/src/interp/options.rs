//! Run configuration: execution limits, host capabilities and the options bundle.

#[cfg(doc)]
use super::{eval, run_method, StaticStore, VmError};
use super::{StaticField, MAX_CALL_DEPTH};
use crate::debug::DebugHook;
use crate::external::ExternalModules;
use crate::intrinsics::{DefaultIntrinsics, Intrinsics};
use crate::pinvoke::ExternHandler;
use crate::purity::Purity;
use crate::vm::{OnMissing, Vm};

/// Instructions executed before giving up — guards loops and non-termination.
pub const DEFAULT_BUDGET: usize = 1 << 20;

/// A host for the VM's file reads (`File.ReadAllBytes`/`File.ReadAllText`). The
/// interpreter never touches the filesystem itself — it calls through this trait
/// only when one is supplied in [`DefaultIntrinsics::io`], so the embedder decides what,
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
/// through this only when one is supplied in [`DefaultIntrinsics::resources`], so the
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
/// such as `Environment.ProcessorCount`. A [`DefaultIntrinsics`] always has one
/// ([`DefaultIntrinsics::env`]);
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

    /// The UTC time `DateTime.UtcNow` reads (and `Now` and `Today`, through
    /// [`local_utc_offset_ticks`](Self::local_utc_offset_ticks)), in ticks
    /// since 0001-01-01: 2000-01-01T00:00:00Z by default, so a run is
    /// repeatable.
    fn utc_now_ticks(&self) -> i64 {
        630_822_816_000_000_000
    }

    /// How far local time is ahead of UTC, in ticks: `Now`, `ToLocalTime`
    /// and `ToUniversalTime` apply it. 0 by default, a machine on UTC.
    fn local_utc_offset_ticks(&self) -> i64 {
        0
    }

    /// The bytes (`ToByteArray`'s order) of the `sequence`th `Guid.NewGuid`
    /// of a run, counting from 0. By default a version-4 GUID holding
    /// `sequence + 1` in its last bytes, so the first is
    /// `00000000-0000-4000-8000-000000000001`: distinct and repeatable.
    fn new_guid(&self, sequence: u64) -> [u8; 16] {
        let mut bytes = [0; 16];
        bytes[7] = 0x40;
        bytes[8] = 0x80;
        bytes[10..].copy_from_slice(&(sequence + 1).to_be_bytes()[2..]);
        bytes
    }
}

/// The environment [`DefaultIntrinsics::default`] uses: every [`EnvProvider`]
/// default.
#[derive(Clone, Copy, Debug, Default)]
pub struct DefaultEnv;

impl EnvProvider for DefaultEnv {}

/// A resource limit the interpreter stopped on (see [`VmError::LimitExceeded`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[non_exhaustive]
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
    /// The run's allocations together exceeded [`VmLimits::heap_bytes`]:
    /// arrays, `localloc` blocks, strings, builders and collections.
    HeapBytes,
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
    /// The bytes of host memory the run's allocations may take in all, across
    /// nested calls: each array element, `localloc` byte, string byte and
    /// builder or collection element is charged when it is made. Exceeding it
    /// stops the run with [`Limit::HeapBytes`] — so a loop doubling a string,
    /// or a `PadLeft(int.MaxValue)`, stops instead of exhausting the host.
    /// Nothing is given back when storage becomes garbage.
    pub heap_bytes: usize,
}

/// The default [`VmLimits::heap_bytes`]: 256 MiB.
pub const DEFAULT_HEAP_BYTES: usize = 256 << 20;

impl Default for VmLimits {
    fn default() -> Self {
        Self {
            steps: DEFAULT_BUDGET,
            call_depth: MAX_CALL_DEPTH,
            array_len: crate::emul::MAX_MODELED_ARRAY_LEN,
            heap_bytes: DEFAULT_HEAP_BYTES,
        }
    }
}

/// The embedder-supplied capabilities a run reaches out through: the BCL
/// intrinsics (and through [`DefaultIntrinsics`], the environment, file reads
/// and embedded resources), a debugger, and native calls. The default keeps a
/// run fully sandboxed: effectful BCL calls degrade to `Unknown`, nothing
/// observes the run, and a P/Invoke is unevaluable.
#[derive(Clone, Copy)]
pub struct Host<'a> {
    /// The handler for BCL members, which have no IL to run: every call,
    /// `newobj` and static-field read of a catalog member goes through it. The
    /// default is [`DefaultIntrinsics::SANDBOXED`]; set a [`DefaultIntrinsics`]
    /// with other hosts to change the environment or allow file and resource
    /// reads, or a custom [`Intrinsics`] to model members differently.
    pub intrinsics: &'a dyn Intrinsics,
    /// A debugger, or `None` (the default): sees every instruction before it
    /// executes and can change the frame, jump, or stop (see [`DebugHook`]).
    pub debug: Option<&'a dyn DebugHook>,
    /// The native-call host, or `None` (the default). When `None`, a `call` to a
    /// P/Invoke (`extern`) method is unevaluable; set it to
    /// resolve such calls with canned values or a real native library — see
    /// [`ExternHandler`].
    pub pinvoke: Option<&'a dyn ExternHandler>,
    /// Finds the definitions of members of other assemblies, so a call into
    /// one runs that method's IL and its types' fields can be read and
    /// written. Asked after the catalog's models, for what would otherwise be
    /// an unmodeled call. `None` (the default) keeps every member of another
    /// assembly unmodeled; [`LoadedDependencies`](crate::LoadedDependencies)
    /// resolves through the dependencies loaded for the module.
    pub external: Option<&'a dyn ExternalModules>,
}

impl Default for Host<'_> {
    fn default() -> Self {
        Self {
            intrinsics: &DefaultIntrinsics::SANDBOXED,
            debug: None,
            pinvoke: None,
            external: None,
        }
    }
}

impl std::fmt::Debug for Host<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Host")
            .field("debug", &self.debug.is_some())
            .field("pinvoke", &self.pinvoke.is_some())
            .field("external", &self.external.is_some())
            .finish_non_exhaustive()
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
    /// Whether the run may skip unmodeled calls, accept effects and read the
    /// environment ([`Purity::Permissive`], the default), stops on them
    /// ([`Purity::Strict`]) so the value it computes depends only on its
    /// arguments and the module, or also on any use of state that outlives
    /// it ([`Purity::ArgumentsOnly`]). See [`purity`](crate::purity).
    pub purity: Purity,
    /// Which static fields a [`Purity::ArgumentsOnly`] run may read: those
    /// the function answers `true` for, and no other. Answer `true` for a
    /// field whose value is the same at every call the run stands in for:
    /// its type's initializer has completed, nothing writes it afterwards,
    /// and nothing writes the contents of an array or object it holds.
    ///
    /// The function is asked about every static the run reads, `initonly`
    /// ones included, except a `const` (`literal`) field and the statics of
    /// a type the run is itself initializing, which are always read.
    ///
    /// `None` (the default) leaves it to the run, which reads only an
    /// `initonly` field of a type that is immutable data (a number, `bool`,
    /// `char`, string, enum, or a struct made of those) whose type's
    /// initializer wasn't abandoned part-way.
    ///
    /// Other runs read every static.
    ///
    /// ```
    /// use hao::dotnet::il::Emitter;
    /// use hao::prelude::*;
    /// use hao_vm::{Impurity, Purity, Run, StaticField, StaticStore, Value, VmError, VmOptions};
    ///
    /// // static readonly int[] Table;   static int First() => Table[0];
    /// let mut module = Module::new("Demo", ModuleKind::Dll, TargetRuntime::NetCore(9));
    /// let holder = module.add_static_class("Demo", "Holder").unwrap();
    /// let table = holder.add_field(Field::new(
    ///     FieldFlags::Public | FieldFlags::Static | FieldFlags::InitOnly,
    ///     "Table",
    ///     FieldSig::new(TypeSig::sz_array(TypeSig::INT32)),
    /// ));
    /// let read = table.clone();
    /// let first = holder.add_method(
    ///     Method::public_static("First", MethodSig::new_static(TypeSig::INT32, vec![]))
    ///         .with_body(Emitter::build(move |e| {
    ///             e.ldsfld(read).ldc_i4(0).op(hao::dotnet::il::OpCode::Ldelem_I4).ret();
    ///         })),
    /// );
    /// let mut statics = StaticStore::new();
    /// statics.set(&table, Value::array(Some(TypeSig::INT32), vec![Value::I32(7)]));
    ///
    /// // The slot is `initonly`, but other code may write the array's cells.
    /// let options = VmOptions { purity: Purity::ArgumentsOnly, ..VmOptions::default() };
    /// let run = Run::method(&first).statics(&mut statics).options(options);
    /// assert!(matches!(run.explained(), Err(VmError::Impure(Impurity::StaticRead(_)))));
    ///
    /// // The caller knows nothing does.
    /// let invariant = |field: &StaticField| field.field == table;
    /// let options = VmOptions { invariant_statics: Some(&invariant), ..options };
    /// let run = Run::method(&first).statics(&mut statics).options(options);
    /// assert_eq!(run.explained().ok(), Some(Value::I32(7)));
    /// ```
    pub invariant_statics: Option<&'a dyn Fn(&StaticField) -> bool>,
    /// Keep the static fields the run reads and the types it uses in
    /// [`VmReport::statics`](super::VmReport::statics) (`false` by default):
    /// what the run's value may depend on besides its arguments, and which
    /// type initializers it needs to have run.
    pub record_statics: bool,
}

impl std::fmt::Debug for VmOptions<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VmOptions")
            .field("limits", &self.limits)
            .field("host", &self.host)
            .field("vm", &self.vm.is_some())
            .field("on_missing", &self.on_missing)
            .field("init_types", &self.init_types)
            .field("purity", &self.purity)
            .field("invariant_statics", &self.invariant_statics.is_some())
            .field("record_statics", &self.record_statics)
            .finish()
    }
}
