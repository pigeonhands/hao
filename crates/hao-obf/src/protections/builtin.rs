//! Every built-in protection as a single enum, [`BuiltinProtection`].

use crate::pipeline::{Context, Protection};
use crate::protections::{
    anti_debug::AntiDebug, anti_ildasm::AntiIlDasm, anti_tamper::AntiTamper,
    arithmetic::Arithmetic, constant_pool::ConstantPool, constants::Constants,
    controlflow::ControlFlow, mba::Mba, opaque::OpaquePredicates,
    opaque_field::OpaqueFieldPredicates, reference_proxy::ReferenceProxy, rename::Rename,
    resources::Resources, typescramble::TypeScramble, vm::Vm,
};
use crate::Result;

/// The closed set of built-in protections, as one enum — the counterpart to the
/// open [`Protection`] trait (which anyone can `impl`). Configurable passes
/// carry their config; the rest are unit variants (run at default config). It
/// `impl`s [`Protection`] itself (dispatching to the inner pass), so
/// [`Obfuscator::add_protection`](crate::Obfuscator::add_protection) takes a
/// `BuiltinProtection` directly. Reflected under the `reflect` feature, so a CLI
/// or scripting host can enumerate, construct and match protections from one
/// source instead of a hand-maintained list.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
pub enum BuiltinProtection {
    /// Encrypt string literals, integer constants and array initializers.
    Constants(Constants),
    /// Rename types, methods and fields.
    Rename(Rename),
    /// Obfuscate control flow (a `switch` dispatcher, or shuffled blocks).
    ControlFlow(ControlFlow),
    /// Route calls through generated proxy methods.
    ReferenceProxy,
    /// Make static methods' class-typed parameters and returns generic.
    TypeScramble,
    /// Exit when a debugger is attached.
    AntiDebug,
    /// Mark the assembly so ILDasm refuses to disassemble it.
    AntiIlDasm,
    /// Check a hash of the file on load, exiting if it was modified.
    AntiTamper,
    /// Encrypt embedded resources, decrypted when they're read.
    Resources,
    /// Mixed Boolean-Arithmetic: rewrite a binary op as an equal MBA expression.
    Mba,
    /// Integer constant mutation: each `ldc.i4` becomes an arithmetic expression.
    Arithmetic,
    /// Prefix each method with an always-true opaque predicate.
    OpaquePredicates,
    /// Opaque predicates driven by an injected static field.
    OpaqueFieldPredicates,
    /// Collect integer literals into a static array accessed by index.
    ConstantPool,
    /// Virtualize eligible int methods into VM bytecode + an interpreter.
    Vm,
    /// An RSA-signed integrity check of the file on load.
    #[cfg(feature = "integrity")]
    Integrity,
}

impl BuiltinProtection {
    /// Every variant at its default configuration, in pipeline order — the full
    /// catalog a CLI/host offers (a superset of [`Obfuscator::all`], which is the
    /// recommended default-on subset).
    ///
    /// [`Obfuscator::all`]: crate::Obfuscator::all
    pub fn all() -> Vec<Self> {
        vec![
            Self::Constants(Constants::default()),
            Self::Rename(Rename::default()),
            Self::ControlFlow(ControlFlow::default()),
            Self::ReferenceProxy,
            Self::TypeScramble,
            Self::AntiDebug,
            Self::AntiIlDasm,
            Self::AntiTamper,
            Self::Resources,
            Self::Mba,
            Self::Arithmetic,
            Self::OpaquePredicates,
            Self::OpaqueFieldPredicates,
            Self::ConstantPool,
            Self::Vm,
            #[cfg(feature = "integrity")]
            Self::Integrity,
        ]
    }

    /// The underlying pass as a trait object (config variants clone their config;
    /// unit variants use the pass's default).
    fn pass(&self) -> Box<dyn Protection> {
        match self {
            Self::Constants(c) => Box::new(c.clone()),
            Self::Rename(c) => Box::new(c.clone()),
            Self::ControlFlow(c) => Box::new(c.clone()),
            Self::ReferenceProxy => Box::new(ReferenceProxy::default()),
            Self::TypeScramble => Box::new(TypeScramble::default()),
            Self::AntiDebug => Box::new(AntiDebug::default()),
            Self::AntiIlDasm => Box::new(AntiIlDasm::default()),
            Self::AntiTamper => Box::new(AntiTamper::default()),
            Self::Resources => Box::new(Resources::default()),
            Self::Mba => Box::new(Mba),
            Self::Arithmetic => Box::new(Arithmetic),
            Self::OpaquePredicates => Box::new(OpaquePredicates),
            Self::OpaqueFieldPredicates => Box::new(OpaqueFieldPredicates),
            Self::ConstantPool => Box::new(ConstantPool),
            Self::Vm => Box::new(Vm),
            #[cfg(feature = "integrity")]
            Self::Integrity => Box::new(crate::protections::integrity::Integrity::default()),
        }
    }
}

impl Protection for BuiltinProtection {
    fn name(&self) -> &str {
        match self {
            Self::Constants(_) => "constants",
            Self::Rename(_) => "rename",
            Self::ControlFlow(_) => "control-flow",
            Self::ReferenceProxy => "reference-proxy",
            Self::TypeScramble => "typescramble",
            Self::AntiDebug => "anti-debug",
            Self::AntiIlDasm => "anti-ildasm",
            Self::AntiTamper => "anti-tamper",
            Self::Resources => "resources",
            Self::Mba => "mba",
            Self::Arithmetic => "arithmetic",
            Self::OpaquePredicates => "opaque-predicates",
            Self::OpaqueFieldPredicates => "opaque-field-predicates",
            Self::ConstantPool => "constant-pool",
            Self::Vm => "vm",
            #[cfg(feature = "integrity")]
            Self::Integrity => "integrity",
        }
    }

    fn run(&self, cx: &mut Context<'_>) -> Result<()> {
        self.pass().run(cx)
    }

    fn writer_hook(&self) -> Option<Box<dyn hao::dotnet::WriterHook>> {
        self.pass().writer_hook()
    }
}
