//! Every built-in protection as a single enum, [`BuiltinProtection`].

use crate::pipeline::{Context, Protection};
#[cfg(feature = "body_encryption")]
use crate::protections::body_encryption::BodyEncryption;
#[cfg(feature = "compressor")]
use crate::protections::compressor::Compressor;
#[cfg(feature = "integrity")]
use crate::protections::integrity::Integrity;
use crate::protections::{
    anti_debug::AntiDebug,
    anti_dump::AntiDump,
    anti_ildasm::AntiIlDasm,
    anti_tamper::AntiTamper,
    arithmetic::Arithmetic,
    constant_pool::ConstantPool,
    constants::Constants,
    controlflow::ControlFlow,
    field_proxy::FieldProxy,
    interleaved_mba::InterleavedMba,
    mba::Mba,
    metadata_tricks::{DecoyStream, UnsortedTables},
    opaque::OpaquePredicates,
    opaque_field::OpaqueFieldPredicates,
    reference_proxy::ReferenceProxy,
    rename::Rename,
    resources::Resources,
    typescramble::TypeScramble,
    vm::Vm,
};
use crate::Result;

/// Generates [`BuiltinProtection`] from a single list of `Variant(PassType)`
/// entries: the enum, [`all`](BuiltinProtection::all), a private `inner`
/// accessor, and the [`Protection`] impl — which forwards `name`/`run`/
/// `on_write` to the wrapped pass's own methods. One list is the only place
/// the variants are named, so the forwarding can never drift from the passes.
///
/// Each entry may carry doc comments (kept on the enum variant) and an optional
/// `#[cfg(..)]` (kept on the variant, the `all` push and the `inner` arm).
macro_rules! builtin_protections {
    ($(
        $(#[doc = $doc:literal])*
        $(#[cfg($cfg:meta)])?
        $variant:ident($pass:ty)
    ),* $(,)?) => {
        /// The closed set of built-in protections, as one enum — the counterpart
        /// to the open [`Protection`] trait (which anyone can `impl`). Every
        /// variant carries its pass (and so its configuration), and the enum
        /// forwards the [`Protection`] methods to it, so
        /// [`Obfuscator::add_protection`](crate::Obfuscator::add_protection) takes
        /// a `BuiltinProtection` directly. Reflected under the `reflect` feature,
        /// so a CLI or scripting host can enumerate, construct and match
        /// protections — with their config — from one source.
        #[derive(Debug, Clone)]
        #[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
        pub enum BuiltinProtection {
            $(
                $(#[doc = $doc])*
                $(#[cfg($cfg)])?
                $variant($pass),
            )*
        }

        impl BuiltinProtection {
            /// Every variant at its default configuration, in pipeline order — the
            /// full catalog a CLI/host offers (a superset of [`Obfuscator::all`],
            /// the recommended default-on subset).
            ///
            /// [`Obfuscator::all`]: crate::Obfuscator::all
            pub fn all() -> Vec<Self> {
                let mut passes = Vec::new();
                $(
                    $(#[cfg($cfg)])?
                    passes.push(Self::$variant(<$pass>::default()));
                )*
                passes
            }

            /// The wrapped pass as a trait object, for forwarding.
            fn inner(&self) -> &dyn Protection {
                match self {
                    $(
                        $(#[cfg($cfg)])?
                        Self::$variant(pass) => pass,
                    )*
                }
            }
        }

        impl Protection for BuiltinProtection {
            fn name(&self) -> &str {
                self.inner().name()
            }

            fn run(&self, cx: &mut Context<'_>) -> Result<()> {
                self.inner().run(cx)
            }

            fn on_write(&self, options: &mut hao::dotnet::WriterOptions) {
                self.inner().on_write(options)
            }
        }
    };
}

builtin_protections! {
    /// Encrypt string literals, integer constants and array initializers.
    Constants(Constants),
    /// Rename types, methods and fields.
    Rename(Rename),
    /// Obfuscate control flow (a `switch` dispatcher, or shuffled blocks).
    ControlFlow(ControlFlow),
    /// Route calls through generated proxy methods.
    ReferenceProxy(ReferenceProxy),
    /// Route field accesses through generated get/set proxy methods.
    FieldProxy(FieldProxy),
    /// Genericize methods' signature types (see [`TypeScramble`]).
    TypeScramble(TypeScramble),
    /// Exit when a debugger is attached.
    AntiDebug(AntiDebug),
    /// Scrub the in-memory PE headers at startup to defeat process dumping
    /// (Windows only; a no-op elsewhere).
    AntiDump(AntiDump),
    /// Mark the assembly so ILDasm refuses to disassemble it.
    AntiIlDasm(AntiIlDasm),
    /// Check a hash of the file on load, exiting if it was modified.
    AntiTamper(AntiTamper),
    /// Write the sort-dependent metadata tables unsorted (a write-time trick).
    UnsortedTables(UnsortedTables),
    /// Append an unreferenced decoy metadata stream (a write-time trick).
    DecoyStream(DecoyStream),
    /// Encrypt embedded resources, decrypted when they're read.
    Resources(Resources),
    /// Mixed Boolean-Arithmetic: rewrite a binary op as an equal MBA expression.
    Mba(Mba),
    /// Interleaved MBA: weave MBA expressions across nearby operations.
    InterleavedMba(InterleavedMba),
    /// Integer constant mutation: each `ldc.i4` becomes an arithmetic expression.
    Arithmetic(Arithmetic),
    /// Prefix each method with an always-true opaque predicate.
    OpaquePredicates(OpaquePredicates),
    /// Opaque predicates driven by an injected static field.
    OpaqueFieldPredicates(OpaqueFieldPredicates),
    /// Collect integer literals into a static array accessed by index.
    ConstantPool(ConstantPool),
    /// Virtualize eligible int methods into VM bytecode + an interpreter.
    Vm(Vm),
    /// An RSA-signed integrity check of the file on load.
    #[cfg(feature = "integrity")]
    Integrity(Integrity),
    /// Pack the whole assembly into a compressed resource inside a loader stub.
    #[cfg(feature = "compressor")]
    Compressor(Compressor),
    /// Encrypt eligible method IL bodies at rest, rebuilt at load (.NET Core).
    #[cfg(feature = "body_encryption")]
    BodyEncryption(BodyEncryption),
}

impl BuiltinProtection {
    /// The recommended default-on subset, in pipeline order — the exact set
    /// [`Obfuscator::all`](crate::Obfuscator::all) applies. Hand-picked, unlike
    /// [`all`](Self::all) (the full catalog), and the single source of truth for
    /// that default so the two can't drift.
    pub fn default_set() -> Vec<Self> {
        vec![
            Self::Arithmetic(Arithmetic::default()),
            Self::Constants(Constants::default()),
            Self::Mba(Mba::default()),
            Self::InterleavedMba(InterleavedMba::default()),
            Self::ReferenceProxy(ReferenceProxy::default()),
            Self::FieldProxy(FieldProxy::default()),
            Self::Rename(Rename::default()),
            Self::AntiDebug(AntiDebug::default()),
            Self::ControlFlow(ControlFlow::default()),
            Self::OpaquePredicates(OpaquePredicates::default()),
            Self::TypeScramble(TypeScramble::default()),
            Self::AntiIlDasm(AntiIlDasm::default()),
        ]
    }
}
