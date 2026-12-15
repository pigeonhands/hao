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
//! Both are runtime-legal — the CLR re-sorts tables on load and ignores extra
//! streams — but they trip naive parsers that assume the standard table order
//! or the fixed five-stream set.
//!
//! [`run`]: Protection::run

use crate::pipeline::{Context, Protection};
use crate::Result;
use hao::dotnet::{DecoyStreamHook, UnsortedTablesHook, WriterOptions};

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
