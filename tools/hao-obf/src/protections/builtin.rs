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

/// `true` when a catalog entry carries the trailing `default` marker, `false`
/// when it doesn't — lets [`builtin_protections`] turn the marker's presence
/// into a compile-time flag.
macro_rules! default_flag {
    () => {
        false
    };
    (default) => {
        true
    };
}

/// Generates [`BuiltinProtection`] from a single list of `Variant(PassType)`
/// entries: the enum, [`all`](BuiltinProtection::all), a private `inner`
/// accessor, and the [`Protection`] impl — which forwards `name`/`run`/
/// `on_write` to the wrapped pass's own methods. One list is the only place
/// the variants are named, so the forwarding can never drift from the passes.
///
/// Each entry may carry doc comments (kept on the enum variant) and an optional
/// `#[cfg(..)]` (kept on the variant, the `all` push and the `inner` arm). A
/// trailing `default` puts it in [`default_set`](BuiltinProtection::default_set).
macro_rules! builtin_protections {
    ($(
        $(#[doc = $doc:literal])*
        $(#[cfg($cfg:meta)])?
        $variant:ident($pass:ty) $($on:ident)?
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
            /// full catalog a CLI/host offers (a superset of [`default_set`], the
            /// recommended default-on subset).
            ///
            /// [`default_set`]: Self::default_set
            pub fn all() -> Vec<Self> {
                let mut passes = Vec::new();
                $(
                    $(#[cfg($cfg)])?
                    passes.push(Self::$variant(<$pass>::default()));
                )*
                passes
            }

            /// The recommended default-on subset at default configuration, in
            /// pipeline (declaration) order — the exact set
            /// [`Obfuscator::all`](crate::Obfuscator::all) applies. A filtered
            /// view of [`all`](Self::all) (the entries flagged on in the one
            /// catalog list), so the set and its order can't drift from `all`.
            pub fn default_set() -> Vec<Self> {
                let mut passes = Vec::new();
                $(
                    $(#[cfg($cfg)])?
                    if default_flag!($($on)?) {
                        passes.push(Self::$variant(<$pass>::default()));
                    }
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

// The one catalog: declaration order IS the pipeline order every consumer runs
// (`all`, `Obfuscator`, the CLI), and the trailing `default` marker flags the
// recommended default-on subset (`Obfuscator::all` / `default_set`). The
// default-on passes appear in their recommended order; the off passes are
// interleaved near their on-pass cousins. Adding a protection is one line here.
builtin_protections! {
    /// Integer constant mutation: each `ldc.i4` becomes an arithmetic expression.
    Arithmetic(Arithmetic) default,
    /// Encrypt string literals, integer constants and array initializers.
    Constants(Constants) default,
    /// Collect integer literals into a static array accessed by index.
    ConstantPool(ConstantPool),
    /// Mixed Boolean-Arithmetic: rewrite a binary op as an equal MBA expression.
    Mba(Mba) default,
    /// Interleaved MBA: weave MBA expressions across nearby operations.
    InterleavedMba(InterleavedMba) default,
    /// Route calls through generated proxy methods.
    ReferenceProxy(ReferenceProxy) default,
    /// Route field accesses through generated get/set proxy methods.
    FieldProxy(FieldProxy) default,
    /// Rename types, methods and fields.
    Rename(Rename) default,
    /// Exit when a debugger is attached.
    AntiDebug(AntiDebug) default,
    /// Scrub the in-memory PE headers at startup to defeat process dumping
    /// (Windows only; a no-op elsewhere).
    AntiDump(AntiDump),
    /// Obfuscate control flow (a `switch` dispatcher, or shuffled blocks).
    ControlFlow(ControlFlow) default,
    /// Prefix each method with an always-true opaque predicate.
    OpaquePredicates(OpaquePredicates) default,
    /// Opaque predicates driven by an injected static field.
    OpaqueFieldPredicates(OpaqueFieldPredicates),
    /// Virtualize eligible int methods into VM bytecode + an interpreter.
    Vm(Vm),
    /// Genericize methods' signature types (see [`TypeScramble`]).
    TypeScramble(TypeScramble) default,
    /// Encrypt eligible method IL bodies at rest, rebuilt at load (.NET Core).
    #[cfg(feature = "body_encryption")]
    BodyEncryption(BodyEncryption),
    /// Encrypt embedded resources, decrypted when they're read.
    Resources(Resources),
    /// Mark the assembly so ILDasm refuses to disassemble it.
    AntiIlDasm(AntiIlDasm) default,
    /// Check a hash of the file on load, exiting if it was modified.
    AntiTamper(AntiTamper),
    /// An RSA-signed integrity check of the file on load.
    #[cfg(feature = "integrity")]
    Integrity(Integrity),
    /// Write the sort-dependent metadata tables unsorted (a write-time trick).
    UnsortedTables(UnsortedTables),
    /// Append an unreferenced decoy metadata stream (a write-time trick).
    DecoyStream(DecoyStream),
    /// Pack the whole assembly into a compressed resource inside a loader stub.
    #[cfg(feature = "compressor")]
    Compressor(Compressor),
}

#[cfg(test)]
mod tests {
    use super::BuiltinProtection;
    use crate::pipeline::Protection;

    /// The default set is a subsequence of the full catalog: same membership
    /// and order as `all`, just filtered — so the two can't drift.
    #[test]
    fn default_set_is_a_subsequence_of_all() {
        let all: Vec<String> = BuiltinProtection::all()
            .iter()
            .map(|p| p.name().to_owned())
            .collect();
        let defaults: Vec<String> = BuiltinProtection::default_set()
            .iter()
            .map(|p| p.name().to_owned())
            .collect();
        let mut it = all.iter();
        for d in &defaults {
            assert!(
                it.any(|a| a == d),
                "default `{d}` is missing from `all`, or out of catalog order"
            );
        }
    }
}
