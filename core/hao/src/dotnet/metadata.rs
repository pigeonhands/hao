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

/// Options for parsing [`Metadata`] out of a PE image — the reader-layer
/// subset of [`ModuleLoadOptions`](crate::dotnet::module::ModuleLoadOptions), usable on
/// its own when parsing metadata without building a [`Module`](crate::Module).
///
/// All default to the strict, spec-faithful behaviour; each flag opts into a
/// lenient recovery that a real obfuscator or a malformed image may require.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
#[non_exhaustive]
pub struct MetadataLoadOptions {
    /// Error when a `#Strings`, `#Blob`, or `#GUID` heap stream is absent,
    /// instead of substituting an empty heap.
    ///
    /// Default `false`: a missing optional heap becomes an empty one (what the
    /// runtime does), so an assembly that simply has no blobs still loads. Set
    /// `true` to require every heap to be physically present.
    pub strict_missing_heaps: bool,
    /// When the PE's data-directory array is too short to include the CLI
    /// header (a header-shrinking trick: `NumberOfRvaAndSizes` is lowered so
    /// directory #14 is gone), scan the image for the metadata root instead of
    /// rejecting it as a non-.NET binary.
    ///
    /// Default `false`: such an image is rejected. Set `true` to recover it —
    /// an opt-in heuristic, since it trusts a located `BSJB` signature.
    pub recover_clr_header: bool,
    /// Error when a metadata stream's declared size overruns the section's
    /// physical data, instead of clamping it to the bytes present.
    ///
    /// An obfuscator can inflate a stream's size in the directory so it runs
    /// past the section's raw data into its zero-filled virtual tail (the
    /// oversized-stream / "virtual segment" trick); the runtime maps that tail
    /// as zeroes, so the image still runs. Default `false`: clamp the stream to
    /// the bytes actually present so it loads (an index into the missing tail is
    /// then a per-access bounds error). Set `true` to require every stream to
    /// fit within its section's raw data.
    pub strict_stream_bounds: bool,
}

impl MetadataLoadOptions {
    /// Sets [`strict_missing_heaps`](Self::strict_missing_heaps), returning `self`.
    pub fn with_strict_missing_heaps(mut self, strict_missing_heaps: bool) -> Self {
        self.strict_missing_heaps = strict_missing_heaps;
        self
    }

    /// Sets [`recover_clr_header`](Self::recover_clr_header), returning `self`.
    pub fn with_recover_clr_header(mut self, recover_clr_header: bool) -> Self {
        self.recover_clr_header = recover_clr_header;
        self
    }

    /// Sets [`strict_stream_bounds`](Self::strict_stream_bounds), returning `self`.
    pub fn with_strict_stream_bounds(mut self, strict_stream_bounds: bool) -> Self {
        self.strict_stream_bounds = strict_stream_bounds;
        self
    }
}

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

impl std::fmt::Debug for Metadata<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Metadata")
            .field("version", &self.version)
            .field("metadata_type", &self.metadata_type)
            .field("image_len", &self.data.len())
            .finish_non_exhaustive()
    }
}

impl<'a> Metadata<'a> {
    /// Parses a PE file's bytes and reads its .NET metadata.
    ///
    /// Fails with [`NotDotNetBinary`](HaoError::NotDotNetBinary) for a native image.
    pub fn parse(data: &'a [u8]) -> Result<Self> {
        Self::parse_with_options(data, MetadataLoadOptions::default())
    }

    /// Like [`parse`](Self::parse) with explicit [`MetadataLoadOptions`].
    pub fn parse_with_options(data: &'a [u8], options: MetadataLoadOptions) -> Result<Self> {
        Self::from_image_with_options(PEImage::load_bytes(data)?, options)
    }

    /// Reads .NET metadata from an already-parsed PE image, instead of parsing
    /// bytes.
    pub fn from_image(pe_image: PEImage<'a>) -> Result<Self> {
        Self::from_image_with_options(pe_image, MetadataLoadOptions::default())
    }

    /// Like [`from_image`](Self::from_image) with explicit [`MetadataLoadOptions`].
    pub fn from_image_with_options(
        pe_image: PEImage<'a>,
        options: MetadataLoadOptions,
    ) -> Result<Self> {
        let cor20_header = match pe_image.read_clr_rt_header() {
            Ok(header) => header,
            // A shrunk data-directory array hides the CLI header; recover the
            // metadata root by signature if the caller opted in.
            Err(HaoError::NotDotNetBinary) if options.recover_clr_header => {
                pe_image.recover_clr_rt_header()?
            }
            Err(e) => return Err(e),
        };
        Self::from_image_and_cor20(pe_image, cor20_header, options)
    }

    /// Reads the metadata at the location given by an already-known CLI header,
    /// skipping header detection. Used when re-parsing an image whose header was
    /// recovered or is otherwise already in hand (e.g. re-reading method bodies).
    pub(crate) fn from_image_and_cor20(
        pe_image: PEImage<'a>,
        cor20_header: ImageCor20Header,
        options: MetadataLoadOptions,
    ) -> Result<Self> {
        let data = pe_image.pe.file_bytes();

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
            &options,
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
