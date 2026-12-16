use crate::error::{HaoError, Result};
use crate::io::DataReader;

use pewter::pe::optional_header::data_directories::ImageDataDirectory;
use pewter::pe::optional_header::OptionalHeader;
use pewter::pe::sections::cor20::{Cor20Flags, ImageCor20Header};
use pewter::pe::sections::SectionRow;
use pewter::PEFile;

/// A parsed PE file, with helpers for finding the .NET (CLI) header and reading
/// data at relative virtual addresses. [`Module`](crate::Module) loads through it.
pub struct PEImage<'a> {
    /// The underlying pewter PE file.
    pub pe: PEFile<'a>,
}

impl<'a> PEImage<'a> {
    /// Parses `data` as a PE image; fails with [`BadPeFormat`](HaoError::BadPeFormat).
    pub fn load_bytes(data: &'a [u8]) -> Result<Self> {
        let pe = PEFile::parse(data).map_err(|_| HaoError::BadPeFormat)?;

        Ok(Self { pe })
    }

    /// Wraps an already-parsed [`PEFile`], avoiding a re-parse.
    pub fn from_pe(pe: PEFile<'a>) -> Self {
        Self { pe }
    }

    /// The optional header (entry point, image base, data directories); every
    /// executable image has one.
    pub fn optional_header(&self) -> Result<&OptionalHeader> {
        self.pe
            .optional_header
            .as_ref()
            .ok_or(HaoError::BadPeFormat)
    }

    /// The section containing `rva`, if any.
    pub fn rva_to_section(&self, rva: u32) -> Option<&SectionRow<'_>> {
        self.pe.sections.find_rva(rva as usize)
    }

    /// The file offset that `rva` maps to, via the section that contains it.
    ///
    /// Fails with [`BadRva`](HaoError::BadRva) when no section contains `rva`, or
    /// when it falls in a section's zero-filled tail (addresses backed by no bytes
    /// on disk, i.e. `virtual_size` beyond `size_of_raw_data`).
    pub fn rva_to_file_offset(&self, rva: u32) -> Result<usize> {
        let section = self.rva_to_section(rva).ok_or(HaoError::BadRva(rva))?;
        let (start, end) = section.get_data_range(rva as usize);
        if start >= end {
            return Err(HaoError::BadRva(rva));
        }
        Ok(start)
    }

    /// A reader over the section data starting at `rva`, cut to `size` bytes if
    /// given (otherwise up to the end of the section).
    ///
    /// Fails with [`BadRva`](HaoError::BadRva) if no section contains `rva`.
    pub fn create_reader(&self, rva: u32, size: Option<usize>) -> Result<DataReader<'a>> {
        let data = self
            .pe
            .sections
            .find_rva_data(rva as usize)
            .ok_or(HaoError::BadRva(rva))?;

        let data = match size {
            Some(size) => data.get(..size).ok_or(HaoError::BadRva(rva))?,
            None => data,
        };

        Ok(DataReader::new(data))
    }

    /// Reads the CLI (COR20) header, which locates the metadata, resources and
    /// strong-name signature. Fails with [`NotDotNetBinary`](HaoError::NotDotNetBinary)
    /// for a native image.
    pub fn read_clr_rt_header(&self) -> Result<ImageCor20Header> {
        let clr = self
            .pe
            .read_clr_runtime_header()
            .map_err(|_| HaoError::BadImageFormat("Failed to read image cor20 header"))?;

        let header = clr.ok_or(HaoError::NotDotNetBinary)?;

        Ok(header)
    }

    /// Scans the raw image for the `BSJB` metadata root and synthesises a CLI
    /// header pointing at it.
    ///
    /// For an image whose data-directory array was deliberately shrunk so the
    /// CLI header's directory (#14) is gone — a header-shrinking trick — the
    /// normal [`read_clr_rt_header`](Self::read_clr_rt_header) can't find it.
    /// This locates the metadata by signature instead and fabricates a minimal
    /// `IL_ONLY` header whose metadata directory covers the rest of the hosting
    /// section. Stream sizes within the metadata root still bound every read, so
    /// the synthesised directory size only needs to be an upper bound.
    ///
    /// Returns [`NotDotNetBinary`](HaoError::NotDotNetBinary) if no metadata root
    /// is present. Opt-in, since a located signature is trusted; a native image
    /// that merely contains the bytes `BSJB` would be mis-detected.
    pub fn recover_clr_rt_header(&self) -> Result<ImageCor20Header> {
        let data = self.pe.file_bytes();
        let file_offset = data
            .windows(4)
            .position(|w| w == b"BSJB")
            .ok_or(HaoError::NotDotNetBinary)?;

        // Map the file offset back to an RVA through the section that owns it.
        let (metadata_rva, section_end_rva) = self
            .pe
            .sections
            .0
            .iter()
            .find_map(|section| {
                let raw_start = section.row.pointer_to_raw_data as usize;
                let raw_end = raw_start.saturating_add(section.row.size_of_raw_data as usize);
                (raw_start..raw_end).contains(&file_offset).then(|| {
                    let rva = section.row.virtual_address as usize + (file_offset - raw_start);
                    let end =
                        section.row.virtual_address as usize + section.row.virtual_size as usize;
                    (rva as u32, end as u32)
                })
            })
            .ok_or(HaoError::NotDotNetBinary)?;

        Ok(ImageCor20Header {
            major_rt_version: 2,
            minor_rt_version: 5,
            metadata: ImageDataDirectory {
                virtual_address: metadata_rva,
                size: section_end_rva.saturating_sub(metadata_rva),
            },
            flags: Cor20Flags::IL_ONLY,
            ..ImageCor20Header::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prelude::*;

    #[test]
    fn create_reader_rejects_sizes_past_the_section() {
        let module = Module::new("Demo", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let bytes = module.write().unwrap();
        let image = PEImage::load_bytes(&bytes).unwrap();
        let clr = image.read_clr_rt_header().unwrap();
        let rva = clr.metadata.virtual_address;
        assert!(image.create_reader(rva, Some(4)).is_ok());
        assert!(matches!(
            image.create_reader(rva, Some(usize::MAX)),
            Err(HaoError::BadRva(_))
        ));
    }

    #[test]
    fn recovery_finds_the_same_metadata_root_as_the_real_header() {
        let module = Module::new("Demo", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let bytes = module.write().unwrap();
        let image = PEImage::load_bytes(&bytes).unwrap();

        let real = image.read_clr_rt_header().unwrap();
        let recovered = image.recover_clr_rt_header().unwrap();

        // The signature scan maps back to exactly the real metadata RVA.
        assert_eq!(
            recovered.metadata.virtual_address,
            real.metadata.virtual_address
        );
        assert!(recovered.metadata.size > 0);
    }
}
