//! Write-time metadata tricks, expressed as protections.
//!
//! These protections make no change during the transform pass ([`run`] is a
//! no-op); each registers a write-time [`WriterHook`](hao::dotnet::WriterHook)
//! through
//! [`on_write`](Protection::on_write), so the trick runs when the module
//! is serialized through [`Obfuscator::write`](crate::Obfuscator::write). This
//! keeps a write-time trick with the protection that wants it, rather than the
//! obfuscator poking the writer directly.
//!
//! Most are runtime-legal — the CLR re-sorts tables on load, ignores extra
//! streams, and binds each heap to the *first* stream of its name — but they
//! trip naive parsers that assume the standard table order, the fixed
//! five-stream set, or that a heap name appears only once. The exception is
//! [`ShrinkDataDirectories`], whose runtime-legality depends on the loader and
//! so is verified by executing the output rather than assumed.
//!
//! [`run`]: Protection::run

use crate::pipeline::{Context, Protection};
use crate::Result;
use hao::dotnet::{
    DecoyStreamHook, ShadowHeapHook, ShrinkDataDirectoriesHook, UnsortedTablesHook, WriterOptions,
};

// Re-exported so a caller can pick the shadowed heap without reaching into
// `hao::dotnet`.
pub use hao::dotnet::ShadowHeapKind;

/// Writes the sort-dependent metadata tables unsorted (advertising
/// `SORTED = 0`) via an [`UnsortedTablesHook`]. Runtime-legal — the CLR re-sorts
/// on load — but it trips parsers that assume the standard ascending order.
#[derive(Debug, Clone, Copy, Default)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct UnsortedTables {}

impl UnsortedTables {
    /// An unsorted-tables protection.
    pub fn new() -> Self {
        Self {}
    }
}

impl Protection for UnsortedTables {
    fn name(&self) -> &str {
        "unsorted-tables"
    }

    fn run(&self, _cx: &mut Context<'_>) -> Result<()> {
        Ok(())
    }

    fn on_write(&self, options: &mut WriterOptions) {
        options.add_hook(Box::new(UnsortedTablesHook::new()));
    }
}

/// Appends an extra, unreferenced metadata stream the CLR ignores via a
/// [`DecoyStreamHook`] — a cheap decoy that breaks tools assuming the fixed
/// five-stream set.
#[derive(Debug, Clone, Copy, Default)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct DecoyStream {}

impl DecoyStream {
    /// A decoy-stream protection.
    pub fn new() -> Self {
        Self {}
    }
}

impl Protection for DecoyStream {
    fn name(&self) -> &str {
        "decoy-stream"
    }

    fn run(&self, _cx: &mut Context<'_>) -> Result<()> {
        Ok(())
    }

    fn on_write(&self, options: &mut WriterOptions) {
        options.add_hook(Box::new(DecoyStreamHook::new()));
    }
}

/// Shadows a real heap (`#Strings` by default) with a second, same-named stream
/// carrying perturbed decoy content placed before the genuine heap, via a
/// [`ShadowHeapHook`]. Runtime-legal — the CoreCLR runtime binds each heap to
/// the *last* stream of its name, so the genuine heap (emitted after the decoy)
/// wins — but a parser that takes the *first* stream of a name (dnlib, dnSpy,
/// de4dot) binds the decoy and resolves every index into garbage.
#[derive(Debug, Clone, Copy, Default)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct ShadowHeap {
    /// Which heap to shadow.
    pub heap: ShadowHeapKind,
}

impl ShadowHeap {
    /// A shadow-heap protection targeting `#Strings` (the default).
    pub fn new() -> Self {
        Self::default()
    }

    /// A shadow-heap protection targeting a specific heap.
    pub fn for_heap(heap: ShadowHeapKind) -> Self {
        Self { heap }
    }
}

impl Protection for ShadowHeap {
    fn name(&self) -> &str {
        "shadow-heap"
    }

    fn run(&self, _cx: &mut Context<'_>) -> Result<()> {
        Ok(())
    }

    fn on_write(&self, options: &mut WriterOptions) {
        options.add_hook(Box::new(ShadowHeapHook::for_heap(self.heap)));
    }
}

/// Shrinks the PE data-directory count so the CLR-runtime-header directory
/// (index 14) is no longer advertised, via a [`ShrinkDataDirectoriesHook`] — the
/// header-shrinking trick hao reads back with
/// [`MetadataLoadOptions::recover_clr_header`](hao::dotnet::MetadataLoadOptions::recover_clr_header).
/// A tool that locates the metadata through directory #14 can no longer find it
/// and must fall back to scanning for the `BSJB` metadata root.
///
/// Unlike the other metadata tricks, its runtime-legality depends on the loader
/// and is not universal; it is verified by executing the output on the targeted
/// runtimes.
#[derive(Debug, Clone, Copy, Default)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct ShrinkDataDirectories {}

impl ShrinkDataDirectories {
    /// A data-directory-shrinking protection (drops the CLR header directory).
    pub fn new() -> Self {
        Self {}
    }
}

impl Protection for ShrinkDataDirectories {
    fn name(&self) -> &str {
        "shrink-data-directories"
    }

    fn run(&self, _cx: &mut Context<'_>) -> Result<()> {
        Ok(())
    }

    fn on_write(&self, options: &mut WriterOptions) {
        options.add_hook(Box::new(ShrinkDataDirectoriesHook::new()));
    }
}
