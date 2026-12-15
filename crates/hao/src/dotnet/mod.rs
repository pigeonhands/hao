//! Everything .NET: the [`Module`] model and its entries, signatures, IL, the raw
//! metadata, and C# output. The crate root lists what each module is for.

pub mod bind;
pub mod class;
pub mod csharp;
pub mod entries;
pub mod il;
pub mod md;
pub mod metadata;
pub mod module;
pub mod signature;
mod writer;

pub use metadata::Metadata;
pub use module::Module;
#[cfg(feature = "signing")]
pub use writer::SnkKey;
pub use writer::{
    DecoyStreamHook, MetadataEdit, MetadataTable, NoHook, UnsortedTablesHook, WriterHook,
    WriterOptions,
};
