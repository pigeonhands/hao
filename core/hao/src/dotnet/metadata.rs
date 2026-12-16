//! Locating and parsing the raw .NET metadata in a PE image.
//!
//! [`Metadata`] is the low-level view a [`Module`](crate::Module) is built from:
//! the metadata root and stream headers plus the parsed tables (`#~`) and heaps
//! (`#Strings`, `#US`, `#Blob`, `#GUID`). Most code should use
//! [`Module`](crate::Module) and the typed [`entries`](crate::dotnet::entries)
//! instead; reach for this only to inspect the tables and heaps directly.

use pewter::pe::sections::cor20::ImageCor20Header;

use super::md::streams::MetadataStreams;
use crate::dotnet::md::metadata_header::{MetadataHeader, MetadataType};
use crate::error::{HaoError, Result};
use crate::io::PEImage;

/// The raw .NET metadata of a PE image: its CLI header and the metadata streams
/// (tables and heaps), before they are turned into entries.
///
/// Most code wants [`Module`](crate::Module), which is built from this by
/// [`Module::from_metadata`](crate::Module::from_metadata). Use it directly to
/// read the tables without building a module.
pub struct Metadata<'a> {
    /// The whole file the image was parsed from.
    pub data: &'a [u8],
    /// The parsed PE image.
    pub pe_image: PEImage<'a>,
    /// The CLI header, which locates the metadata, resources and entry point.
    pub cor20_header: ImageCor20Header,
    /// The runtime version string from the metadata header, e.g. `v4.0.30319`.
    pub version: String,
    /// Whether the tables are compressed (`#~`, the usual case) or uncompressed
    /// (`#-`, edit-and-continue).
    pub metadata_type: MetadataType,
    /// The tables stream and the `#Strings`, `#US`, `#Blob` and `#GUID` heaps.
    pub metadata_streams: MetadataStreams<'a>,
}

impl<'a> Metadata<'a> {
    /// Parses a PE file's bytes and reads its .NET metadata.
    ///
    /// Fails with [`NotDotNetBinary`](HaoError::NotDotNetBinary) for a native image.
    pub fn parse(data: &'a [u8]) -> Result<Self> {
        Self::from_image(PEImage::load_bytes(data)?)
    }

    /// Reads .NET metadata from an already-parsed PE image, instead of parsing
    /// bytes.
    pub fn from_image(pe_image: PEImage<'a>) -> Result<Self> {
        let data = pe_image.pe.file_bytes();
        let cor20_header = pe_image.read_clr_rt_header()?;

        if cor20_header.metadata.virtual_address == 0 {
            return Err(HaoError::BadImageFormat(".NET metadata RVA is 0"));
        }

        let metadata_header = {
            let mut md_header_reader =
                pe_image.create_reader(cor20_header.metadata.virtual_address, None)?;
            MetadataHeader::from_reader(&mut md_header_reader)?
        };

        let metadata_type = metadata_header.metadata_type()?;

        let metadata_streams = MetadataStreams::from_headers(
            &pe_image,
            &metadata_header.streams,
            cor20_header.metadata.virtual_address,
        )?;

        Ok(Self {
            data,
            version: metadata_header.version.into_owned(),
            metadata_type,
            pe_image,
            cor20_header,
            metadata_streams,
        })
    }
}
