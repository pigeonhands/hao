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

impl std::fmt::Debug for PEImage<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PEImage")
            .field("sections", &self.pe.sections.0.len())
            .finish_non_exhaustive()
    }
}

impl<'a> PEImage<'a> {
    /// Parses `data` as a PE image; fails with [`PeError`](HaoError::PeError),
    /// which holds what the PE parser rejected.
    pub fn load_bytes(data: &'a [u8]) -> Result<Self> {
        let pe = PEFile::parse(data).map_err(HaoError::PeError)?;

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

    /// A reader over the section data at `rva`, cut to `size` bytes but clamped
    /// to the bytes physically present instead of failing when `size` overruns
    /// the section's raw data.
    ///
    /// A metadata stream whose declared size runs past its section's raw data
    /// into the zero-filled virtual tail — the oversized-stream / "virtual
    /// segment" obfuscator trick — would make [`create_reader`](Self::create_reader)
    /// fail with [`BadRva`](HaoError::BadRva). The runtime maps that tail as
    /// zeroes and still runs, so clamping to the present bytes keeps the image
    /// loadable; an index into the clamped-off tail is a later per-access bounds
    /// error, never a load failure. Still fails if no section contains `rva`.
    pub fn create_reader_clamped(&self, rva: u32, size: usize) -> Result<DataReader<'a>> {
        let data = self
            .pe
            .sections
            .find_rva_data(rva as usize)
            .ok_or(HaoError::BadRva(rva))?;
        let size = size.min(data.len());
        Ok(DataReader::new(&data[..size]))
    }

    /// Reads `size` bytes at `rva`, zero-filling any part that falls past a
    /// section's raw data but still within its `virtual_size`.
    ///
    /// A section may reserve more virtual space than it stores on disk
    /// (`virtual_size` > `size_of_raw_data`); the loader maps that tail as
    /// zeroes at run time. A `FieldRVA` pointing into such a tail — the
    /// "virtual segment" obfuscation trick, which hides a field initializer
    /// from tools that read straight from the file — would make the plain
    /// [`create_reader`](Self::create_reader) fail with [`BadRva`](HaoError::BadRva)
    /// because no bytes back the address. Modelling the zero-fill instead lets
    /// the initializer read back as the zeroes the runtime would see.
    ///
    /// Unlike the missing-heap / header-shrink tolerances this needs no opt-in:
    /// returning zeroes for a virtual tail is what the runtime does, not a
    /// lenient guess. Fails with [`BadRva`](HaoError::BadRva) only when `rva` is
    /// in no section, or the span runs past the section's virtual end.
    pub fn read_virtual_slice(&self, rva: u32, size: usize) -> Result<Vec<u8>> {
        let section = self.rva_to_section(rva).ok_or(HaoError::BadRva(rva))?;
        let offset = (rva - section.row.virtual_address) as usize;
        // The effective in-memory extent: older linkers leave `virtual_size` 0
        // and rely on `size_of_raw_data`, so take whichever reaches further.
        let virtual_end =
            (section.row.virtual_size as usize).max(section.row.size_of_raw_data as usize);
        if offset.checked_add(size).is_none_or(|end| end > virtual_end) {
            return Err(HaoError::BadRva(rva));
        }

        let mut out = vec![0u8; size];
        // Copy whatever physical bytes the section actually stores here; the
        // remainder of `out` stays zero (the virtual tail).
        let physical = section.get_data(rva as usize);
        let n = physical.len().min(size);
        out[..n].copy_from_slice(&physical[..n]);
        Ok(out)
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
                if !(raw_start..raw_end).contains(&file_offset) {
                    return None;
                }
                // A VirtualSize of 0 (old linkers) means the raw size.
                let virtual_size = match section.row.virtual_size {
                    0 => section.row.size_of_raw_data,
                    size => size,
                };
                let rva = u32::try_from(file_offset - raw_start)
                    .ok()
                    .and_then(|delta| section.row.virtual_address.checked_add(delta));
                let end = section.row.virtual_address.saturating_add(virtual_size);
                Some(rva.map(|rva| (rva, end)))
            })
            .ok_or(HaoError::NotDotNetBinary)?
            .ok_or(HaoError::BadImageFormat(
                "metadata root lies past the 32-bit address space",
            ))?;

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
    fn a_parse_failure_keeps_the_pe_parsers_error() {
        assert!(matches!(
            PEImage::load_bytes(b"MZ, but nothing else"),
            Err(HaoError::PeError(_))
        ));
    }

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
    fn read_virtual_slice_zero_fills_the_section_tail() {
        // Write a real module, then shrink `.text`'s raw size so the section
        // keeps its virtual extent but loses the backing bytes at the end — the
        // shape a `.virtual` FieldRVA segment exploits. (Real content lives in
        // that lost tail, so the module no longer *loads*, but this test drives
        // the PE reader directly, which is all that matters here.)
        let module = Module::new("Demo", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let mut bytes = module.write().unwrap();

        // Locate `.text` by the section that holds the metadata, and read its
        // real geometry (virtual_size can be smaller or larger than the
        // file-aligned raw size, so derive the shrink from it).
        let (va, vsize, raw_off) = {
            let image = PEImage::load_bytes(&bytes).unwrap();
            let md_rva = image.read_clr_rt_header().unwrap().metadata.virtual_address;
            let s = image.rva_to_section(md_rva).unwrap();
            (
                s.row.virtual_address,
                s.row.virtual_size,
                s.row.pointer_to_raw_data,
            )
        };
        assert!(vsize >= 32, "need a section big enough to split");
        // Back only the first half on disk; the rest becomes a zero-filled tail.
        let shrunk_raw = vsize / 2;
        // Patch size_of_raw_data in the section header (name[8] + vsize[4] +
        // va[4] then size_of_raw_data[4] at offset 16).
        let hdr = bytes
            .windows(8)
            .position(|w| w == b".text\0\0\0")
            .expect(".text section header");
        bytes[hdr + 16..hdr + 20].copy_from_slice(&shrunk_raw.to_le_bytes());
        // Keep the header's reported offset in sync with what we measured.
        assert_eq!(
            u32::from_le_bytes(bytes[hdr + 20..hdr + 24].try_into().unwrap()),
            raw_off
        );

        let image = PEImage::load_bytes(&bytes).unwrap();
        let section = image.rva_to_section(va).unwrap();
        assert_eq!(section.row.size_of_raw_data, shrunk_raw);

        let tail_rva = va + shrunk_raw + 8;
        assert!(tail_rva < va + vsize);

        // The scenario must be real: the plain reader cannot read the tail at
        // all (no bytes back it) — that failure is exactly what the zero-fill
        // reader exists to handle. Without this, the test would be vacuous.
        assert!(image.create_reader(tail_rva, Some(16)).is_err());

        // The fix: an address wholly inside the tail reads back as zeroes...
        assert_eq!(
            image.read_virtual_slice(tail_rva, 16).unwrap(),
            vec![0u8; 16]
        );
        // ...the start of the section still reads its real backing bytes...
        assert_eq!(image.read_virtual_slice(va, 8).unwrap(), section.data[..8]);
        // ...a span straddling the raw/virtual boundary keeps the real bytes and
        // zero-fills only the part past the raw end...
        let straddle = image.read_virtual_slice(va + shrunk_raw - 4, 8).unwrap();
        assert_eq!(&straddle[..4], &section.data[shrunk_raw as usize - 4..]);
        assert_eq!(&straddle[4..], &[0u8; 4]);
        // ...and reading past the section's virtual end still fails.
        assert!(matches!(
            image.read_virtual_slice(va, vsize as usize + 1),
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

    #[test]
    fn recovery_sizes_a_section_with_no_virtual_size_by_its_raw_size() {
        // Old linkers leave VirtualSize 0; the loader then uses SizeOfRawData.
        let module = Module::new("Demo", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let mut bytes = module.write().unwrap();
        let hdr = bytes
            .windows(8)
            .position(|w| w == b".text\0\0\0")
            .expect(".text section header");
        bytes[hdr + 8..hdr + 12].copy_from_slice(&0u32.to_le_bytes());

        let image = PEImage::load_bytes(&bytes).unwrap();
        let recovered = image.recover_clr_rt_header().unwrap();
        assert!(recovered.metadata.size > 0);
    }
}
