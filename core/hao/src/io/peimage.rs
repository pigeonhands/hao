use crate::error::{HaoError, Result};
use crate::io::DataReader;

use pewter::pe::optional_header::OptionalHeader;
use pewter::pe::sections::cor20::ImageCor20Header;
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
}
