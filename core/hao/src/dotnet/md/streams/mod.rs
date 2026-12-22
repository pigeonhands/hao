//! The metadata streams: the tables (`#~`) and the heaps their rows point into.
//!
//! [`MetadataStreams`] holds one of each. The heaps are:
//!
//! - [`StringsStream`] (`#Strings`): names, as null-terminated UTF-8.
//! - [`BlobStream`] (`#Blob`): signatures, constant values, attribute arguments.
//! - [`GuidStream`] (`#GUID`): GUIDs, such as the module's MVID.
//! - [`UserStringsStream`] (`#US`): string literals loaded by `ldstr`.

mod blob_stream;
pub mod tables_stream;
mod values_streams;
pub use blob_stream::*;
pub use values_streams::*;

use super::metadata_header::StreamHeader;
use crate::{
    dotnet::metadata::MetadataLoadOptions,
    error::{HaoError, Result},
    io::PEImage,
};
use tables_stream::TablesStreams;

/// Schema version of the tables stream (major, minor), usually 2.0. Some row
/// layouts depend on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version(u8, u8);
impl Version {
    /// Makes a version from its major and minor numbers.
    pub fn new(major_version: u8, minor_version: u8) -> Self {
        Self(major_version, minor_version)
    }
}

/// The streams of a module's metadata.
#[derive(Debug, Clone)]
pub struct MetadataStreams<'a> {
    /// `#~` (or `#-`): the metadata tables.
    pub tables_stream: TablesStreams<'a>,
    /// `#Strings`: names, indexed by
    /// [`StringsStreamOffset`](tables_stream::StringsStreamOffset).
    pub strings_stream: StringsStream<'a>,
    /// `#GUID`: GUIDs, indexed by
    /// [`GuidStreamOffset`](tables_stream::GuidStreamOffset).
    pub guid_stream: GuidStream<'a>,
    /// `#Blob`: signatures and other binary values, indexed by
    /// [`BlobStreamOffset`](tables_stream::BlobStreamOffset).
    pub blob_stream: BlobStream<'a>,
    /// `#US`: string literals for `ldstr`. `None` if the module has none.
    pub user_strings_stream: Option<UserStringsStream<'a>>,
}

impl<'a> MetadataStreams<'a> {
    /// Finds each stream from its header. Stream offsets are relative to the
    /// metadata root, at RVA `metadata_virtual_address`.
    ///
    /// The tables stream (`#~`/`#-`) is always required. A missing `#Strings`,
    /// `#GUID` or `#Blob` heap becomes an empty heap unless
    /// [`MetadataLoadOptions::strict_missing_heaps`] is set. Unknown streams,
    /// such as `#Pdb`, are ignored, except `#JTD`: it marks an Edit and
    /// Continue delta, which is rejected.
    pub fn from_headers(
        pe_image: &PEImage<'a>,
        streams: &[StreamHeader],
        metadata_virtual_address: u32,
        options: &MetadataLoadOptions,
    ) -> Result<Self> {
        let mut strings_stream = None;
        let mut tables_stream = None;
        let mut blob_stream = None;
        let mut guid_stream = None;
        let mut user_strings_stream = None;

        for stream_header in streams {
            // Marks an Edit and Continue delta, whose tables use 4-byte
            // columns throughout and only patch a base image.
            if stream_header.name == "#JTD" {
                return Err(HaoError::BadImageFormat(
                    "Edit and Continue delta metadata (a #JTD stream) is not supported",
                ));
            }
            // `offset` is untrusted, so a plain `u32 + u32` could wrap and point
            // the reader at an unrelated, in-bounds RVA.
            let stream_rva = metadata_virtual_address
                .checked_add(stream_header.offset)
                .ok_or(HaoError::BadImageFormat(
                    "stream offset overflows the metadata RVA",
                ))?;
            // A stream whose declared size overruns the section's raw data (the
            // oversized-stream / virtual-segment trick) is clamped to the bytes
            // present unless the caller asked to be strict, so the image loads.
            let declared = stream_header.stream_size as usize;
            let stream_reader = if options.strict_stream_bounds {
                pe_image.create_reader(stream_rva, Some(declared))?
            } else {
                pe_image.create_reader_clamped(stream_rva, declared)?
            };

            // Last occurrence of a stream name wins: a malformed or obfuscated
            // image can carry a second `#US`/`#Blob`/… stream to shadow the real
            // one, and the CoreCLR runtime binds each heap to the *last* header
            // with that name (verified against CoreCLR 9: a duplicate `#Strings`
            // appended after the real one is the heap the runtime loads from).
            // A real `ldstr`/blob index is written against that bound heap, so
            // matching the runtime is what keeps a shadowed image readable. Each
            // later occurrence therefore overwrites the earlier binding.
            match stream_header.name.as_ref() {
                "#Strings" => strings_stream = Some(StringsStream::from_reader(stream_reader)?),
                "#US" => user_strings_stream = Some(UserStringsStream::from_reader(stream_reader)?),
                "#Blob" => blob_stream = Some(BlobStream::from_reader(stream_reader)?),
                "#GUID" => guid_stream = Some(GuidStream::from_reader(stream_reader)?),
                "#~" | "#-" => tables_stream = Some(TablesStreams::from_reader(stream_reader)?),
                _ => {}
            }
        }

        // The tables stream is structural and always required. The heaps are
        // optional per ECMA-335: an assembly that uses none of a heap may omit
        // it, and the runtime treats the absence as an empty heap. Match that
        // unless the caller asked to be strict.
        let missing_heap = |name: &'static str| {
            if options.strict_missing_heaps {
                Err(HaoError::BadImageFormat(name))
            } else {
                Ok(())
            }
        };

        Ok(Self {
            tables_stream: tables_stream
                .ok_or(HaoError::BadImageFormat("No .net tables stream (#~)"))?,
            // A physical empty `#Strings`/`#Blob` heap is a single `0x00` byte,
            // so index 0 reads as the empty string / zero-length blob. `#GUID`
            // is 16-byte records and index 0 is the nil GUID without a read, so
            // a truly empty slice suffices.
            strings_stream: match strings_stream {
                Some(stream) => stream,
                None => {
                    missing_heap("No strings stream (#Strings)")?;
                    StringsStream { heap_data: &[0] }
                }
            },
            guid_stream: match guid_stream {
                Some(stream) => stream,
                None => {
                    missing_heap("No guid stream (#GUID)")?;
                    GuidStream { heap_data: &[] }
                }
            },
            blob_stream: match blob_stream {
                Some(stream) => stream,
                None => {
                    missing_heap("No blob stream (#Blob)")?;
                    BlobStream { heap_data: &[0] }
                }
            },
            user_strings_stream,
        })
    }
}
