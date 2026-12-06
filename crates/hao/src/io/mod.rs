//! Low-level reading of PE images: [`PEImage`] finds the .NET metadata in a PE
//! file and [`DataReader`] parses bytes from it. Only needed to work below
//! [`Module`](crate::Module).

mod data_reader;
mod peimage;

pub use data_reader::*;
pub use peimage::PEImage;

/// Re-exported so a [`PEImage`] or [`Module`](crate::Module) can be built from a
/// PE parsed with pewter, without a direct pewter dependency.
pub use pewter::PEFile;

/// The owned, editable PE image carried by [`ModulePe`](crate::ModulePe) and
/// used by the writer.
pub use pewter::pe::definition::PEImageDef;
