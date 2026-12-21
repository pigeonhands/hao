//! Everything .NET: the [`Module`] model and its entries, signatures, IL, the raw
//! metadata, and C# output. The crate root lists what each module is for.

pub mod bind;
pub mod class;
pub mod csharp;
pub mod entries;
pub mod flags;
pub mod il;
pub mod md;
pub mod metadata;
pub mod module;
#[cfg(feature = "native")]
#[cfg_attr(docsrs, doc(cfg(feature = "native")))]
pub mod native_signature;
pub mod signature;
mod writer;

pub use md::pdb::{CustomDebugInfo, PdbStreamHeader, PortablePdb, SequencePointInfo};
pub use metadata::{Metadata, MetadataLoadOptions};
pub use module::Module;
#[cfg(feature = "signing")]
pub use writer::SnkKey;
pub use writer::{
    DecoyStreamHook, ImageBytesPhase, MetadataEdit, MetadataTable, NoHook, ShadowHeapHook,
    ShadowHeapKind, ShrinkDataDirectoriesHook, UnsortedTablesHook, WriteOutput, WriterHook,
    WriterOptions, DROP_CLR_HEADER_DIRECTORIES,
};

/// Convenience re-exports of the public metadata-table row types and their
/// column/token types (heap offsets, table indexes, bitflags), so a
/// [`WriterHook`] editing rows through [`MetadataEdit`] can reach for e.g.
/// `use hao::dotnet::{TypeDefTableRow, StringsStreamOffset};` without naming the
/// deep `md::streams::tables_stream` path. The canonical definitions live in
/// [`md::streams::tables_stream`].
#[doc(no_inline)]
pub use md::streams::tables_stream::{coded_tokens::*, *};
