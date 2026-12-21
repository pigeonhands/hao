//! The game binary's contents, read by virtual address.

use pewter::{
    elf::{ElfFile, SegmentType},
    image::{AnyImage, LoadedImage, PeImage},
};

/// The contents of `GameAssembly`, parsed once so reads only translate the
/// address.
#[cfg_attr(feature = "reflect", derive(facet::Facet), facet(opaque))]
pub(crate) struct ImageBytes(Format);

enum Format {
    /// No contents, or none that parse as an image.
    Missing,
    Elf {
        file: Vec<u8>,
        loaded: Vec<LoadedSegment>,
    },
    /// Owns its sections' bytes.
    Pe(Box<PeImage>),
}

/// The part of an ELF segment that has file contents.
struct LoadedSegment {
    vaddr: u64,
    offset: u64,
    file_size: u64,
}

impl ImageBytes {
    /// Parses `file`; an empty or malformed one reads as unmapped everywhere.
    pub(crate) fn parse(file: Vec<u8>) -> Self {
        Self(if ElfFile::is_elf(&file) {
            match ElfFile::parse(&file) {
                Ok(elf) => {
                    let loaded = loaded_segments(&elf);
                    Format::Elf { file, loaded }
                }
                Err(_) => Format::Missing,
            }
        } else if file.is_empty() {
            Format::Missing
        } else {
            PeImage::parse(&file).map_or(Format::Missing, |image| Format::Pe(Box::new(image)))
        })
    }

    /// The contents of an image already parsed from `file`.
    pub(crate) fn from_image(image: AnyImage<'_>, file: &[u8]) -> Self {
        Self(match image {
            AnyImage::Elf(image) => Format::Elf {
                loaded: loaded_segments(image.elf()),
                file: file.to_vec(),
            },
            AnyImage::Pe(image) => Format::Pe(image),
        })
    }

    /// `len` bytes at `vaddr`, or `None` if they aren't all in one mapped,
    /// file-backed range.
    pub(crate) fn read(&self, vaddr: u64, len: usize) -> Option<&[u8]> {
        match &self.0 {
            Format::Missing => None,
            Format::Elf { file, loaded } => {
                let (segment, delta) = loaded.iter().find_map(|segment| {
                    let delta = vaddr.checked_sub(segment.vaddr)?;
                    (delta < segment.file_size).then_some((segment, delta))
                })?;
                let start = segment.offset.checked_add(delta)?;
                let end = segment.offset.checked_add(segment.file_size)?;
                file.get(usize::try_from(start).ok()?..usize::try_from(end).ok()?)?
                    .get(..len)
            }
            Format::Pe(image) => image.bytes(vaddr, len),
        }
    }
}

fn loaded_segments(elf: &ElfFile) -> Vec<LoadedSegment> {
    elf.program_headers
        .iter()
        .filter(|header| header.segment_type == SegmentType::Load)
        .map(|header| LoadedSegment {
            vaddr: header.vaddr,
            offset: header.offset,
            file_size: header.file_size,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use hao::prelude::*;

    use super::*;

    /// An ELF64 file with one loaded segment: `contents` at `vaddr`, followed
    /// by zero-filled memory with no file contents.
    fn elf_with_segment(vaddr: u64, contents: &[u8]) -> Vec<u8> {
        let offset = 64 + 56u64;
        let mut file = b"\x7fELF\x02\x01\x01".to_vec();
        file.resize(16, 0);
        file.extend(3u16.to_le_bytes()); // ET_DYN
        file.extend(62u16.to_le_bytes()); // x86-64
        file.extend(1u32.to_le_bytes());
        // entry, program header offset, section header offset
        file.extend([0u64, 64, 0].map(u64::to_le_bytes).concat());
        file.extend(0u32.to_le_bytes());
        // header sizes and counts: ELF, program (one), section (none)
        file.extend([64u16, 56, 1, 64, 0, 0].map(u16::to_le_bytes).concat());
        file.extend([1u32, 4].map(u32::to_le_bytes).concat()); // PT_LOAD, readable
        let size = contents.len() as u64;
        file.extend(
            [offset, vaddr, vaddr, size, size + 0x1000, 0x1000]
                .map(u64::to_le_bytes)
                .concat(),
        );
        assert_eq!(file.len() as u64, offset);
        file.extend_from_slice(contents);
        file
    }

    /// Both ways to build [`ImageBytes`] read what the parsed image reads.
    fn assert_reads_like_the_image(file: &[u8], addresses: impl Iterator<Item = u64>) {
        let image = AnyImage::load(file).unwrap();
        let parsed = ImageBytes::parse(file.to_vec());
        let from_image = ImageBytes::from_image(AnyImage::load(file).unwrap(), file);
        let mut mapped = 0;
        for vaddr in addresses {
            for len in [0, 1, 16] {
                let expected = image.bytes(vaddr, len);
                assert_eq!(parsed.read(vaddr, len), expected, "{vaddr:#x}+{len}");
                assert_eq!(from_image.read(vaddr, len), expected, "{vaddr:#x}+{len}");
                mapped += expected.is_some() as usize;
            }
        }
        assert_ne!(mapped, 0);
    }

    #[test]
    fn reads_an_elf_by_address() {
        let contents: Vec<u8> = (0..64).collect();
        let file = elf_with_segment(0x1000, &contents);
        let image = ImageBytes::parse(file.clone());
        assert_eq!(image.read(0x1010, 4), Some(&[16, 17, 18, 19][..]));
        assert_eq!(image.read(0x103f, 2), None);
        assert_eq!(image.read(0x0fff, 1), None);
        assert_reads_like_the_image(&file, 0x0ff0..0x1050);
    }

    #[test]
    fn reads_a_pe_by_address() {
        let file = Module::new("Game.dll", ModuleKind::Dll, TargetRuntime::NetFramework)
            .write()
            .unwrap();
        let AnyImage::Pe(image) = AnyImage::load(&file).unwrap() else {
            panic!("the writer makes PE files");
        };
        let base = image
            .file()
            .optional_header
            .windows_specific_fields
            .image_base();
        assert_reads_like_the_image(&file, (base..base + 0x6000).step_by(61));
    }

    #[test]
    fn missing_or_malformed_contents_read_as_unmapped() {
        for file in [&b""[..], b"\x7fELF", b"MZ", b"neither"] {
            assert_eq!(ImageBytes::parse(file.to_vec()).read(0, 1), None);
        }
    }
}
