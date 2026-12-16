//! Raw PE-layout helpers for the module writer: fixing section overlaps,
//! relocating data directories, rebuilding the import and `.reloc` directories,
//! writing the startup stub, and constructing a fresh image. These operate on
//! `pewter` PE structures and carry no .NET metadata logic.

use pewter::pe::{
    coff::{ImageFileCharacteristics, ImageFileMachine},
    definition::{align_up, PEImageDef, SectionHeap},
    optional_header::{
        data_directories::{DataDirectories, ImageDataDirectory, SectionName},
        ImageSubsystem, OptionalHeader,
    },
    sections::{cor20::ImageCor20Header, SectionFlags},
};
use strum::IntoEnumIterator;

use crate::dotnet::module::ModuleKind;

/// When the .text section grows, subsequent sections may overlap. Walk sections
/// in virtual-address order and push any that collide forward (respecting
/// section alignment). Data directories whose RVAs fall inside a moved section
/// are adjusted by the same delta.
pub(super) fn fix_section_overlaps(image: &mut PEImageDef, section_alignment: usize) {
    // Sections are sorted by VA in PEImageDef. Collect the relocations first.
    let mut deltas: Vec<(u32, u32, u32)> = Vec::new(); // (old_va, new_va, old_vsize)
    let mut unmoved: Vec<(u32, u32)> = Vec::new(); // (va, end) of sections left in place
    let mut prev_end: usize = 0;
    for section in image.sections.iter_mut() {
        let va = section.virtual_address as usize;
        let size = section.virtual_size().max(section.data.len());
        if prev_end > va {
            // This section overlaps the previous one. Push it forward.
            let new_va = align_up(prev_end, section_alignment) as u32;
            let old_va = section.virtual_address;
            deltas.push((old_va, new_va, size as u32));
            section.virtual_address = new_va;
        } else {
            unmoved.push((
                section.virtual_address,
                section.virtual_address + size as u32,
            ));
        }
        prev_end = section.virtual_address as usize + size;
    }

    if deltas.is_empty() {
        return;
    }

    // Adjust data directories that point into moved sections.
    relocate_data_directories(&mut image.optional_header.data_directories, &deltas);

    // Adjust the PE entry point only if it pointed into a section that actually
    // moved. The startup stub lives at the end of the (grown) stub section, whose
    // tail can fall inside a later section's *old* VA range — the very overlap
    // that forced the later section to move. Remapping by that section's delta
    // would wrongly bump the entry point, so skip when it already lands in an
    // unmoved section's final range (the normal case: the stub section is first
    // and never moves).
    let entry = image.optional_header.standard_fields.address_of_entry_point;
    let in_unmoved = unmoved.iter().any(|&(va, end)| entry >= va && entry < end);
    if entry != 0 && !in_unmoved {
        for &(old_va, new_va, old_vsize) in &deltas {
            if entry >= old_va && entry < old_va.saturating_add(old_vsize) {
                image.optional_header.standard_fields.address_of_entry_point =
                    new_va + (entry - old_va);
                break;
            }
        }
    }
}

/// Adjusts data directory RVAs that fall inside moved sections.
fn relocate_data_directories(dirs: &mut DataDirectories, deltas: &[(u32, u32, u32)]) {
    // Certificate table is a file offset, not an RVA — skip it.
    for name in SectionName::iter() {
        if matches!(name, SectionName::CertificateTable) {
            continue;
        }
        let dir = dirs.get_directory(name);
        if dir.is_null() {
            continue;
        }
        for &(old_va, new_va, old_vsize) in deltas {
            if dir.virtual_address >= old_va
                && dir.virtual_address < old_va.saturating_add(old_vsize)
            {
                dirs.set_directory(
                    name,
                    ImageDataDirectory {
                        virtual_address: new_va + (dir.virtual_address - old_va),
                        size: dir.size,
                    },
                );
                break;
            }
        }
    }
}

fn import_entry_name(is_dll: bool) -> &'static [u8] {
    if is_dll {
        b"_CorDllMain\0"
    } else {
        b"_CorExeMain\0"
    }
}

/// Builds the import directory (IDT + ILT + hint/name + DLL name) and fills the
/// IAT at the section start. Returns the RVA of the import directory table.
pub(super) fn rebuild_imports(section: &mut SectionHeap, is_pe32_plus: bool, is_dll: bool) -> u32 {
    section.data.resize(align_up(section.data.len(), 4), 0);

    let section_va = section.virtual_address;
    let entry_size = if is_pe32_plus { 8usize } else { 4 };
    let name = import_entry_name(is_dll);

    let block_offset = section.data.len();
    let block_rva = section_va + block_offset as u32;

    let ilt_offset = 40usize;
    let hint_name_offset = ilt_offset + entry_size * 2;
    let dll_name_offset = align_up(hint_name_offset + 2 + name.len(), 2);
    let total = dll_name_offset + b"mscoree.dll\0".len();

    let ilt_rva = block_rva + ilt_offset as u32;
    let hint_name_rva = block_rva + hint_name_offset as u32;
    let dll_name_rva = block_rva + dll_name_offset as u32;

    let mut block = vec![0u8; total];
    block[0..4].copy_from_slice(&ilt_rva.to_le_bytes());
    block[12..16].copy_from_slice(&dll_name_rva.to_le_bytes());
    block[16..20].copy_from_slice(&section_va.to_le_bytes());

    if is_pe32_plus {
        block[ilt_offset..ilt_offset + 8].copy_from_slice(&(hint_name_rva as u64).to_le_bytes());
    } else {
        block[ilt_offset..ilt_offset + 4].copy_from_slice(&hint_name_rva.to_le_bytes());
    }

    block[hint_name_offset + 2..hint_name_offset + 2 + name.len()].copy_from_slice(name);
    block[dll_name_offset..dll_name_offset + b"mscoree.dll\0".len()]
        .copy_from_slice(b"mscoree.dll\0");

    section.data.extend_from_slice(&block);

    if is_pe32_plus {
        section.data[0..8].copy_from_slice(&(hint_name_rva as u64).to_le_bytes());
        section.data[8..16].copy_from_slice(&0u64.to_le_bytes());
    } else {
        section.data[0..4].copy_from_slice(&hint_name_rva.to_le_bytes());
        section.data[4..8].copy_from_slice(&0u32.to_le_bytes());
    }

    block_rva
}

/// Writes the x86 startup stub: `JMP DWORD PTR [image_base + iat_rva]`.
/// Returns `(entry_point_rva, abs_addr_rva)` where `abs_addr_rva` is the RVA
/// of the 4-byte absolute address field (needs a base relocation).
pub(super) fn write_startup_stub_x86(
    section: &mut SectionHeap,
    image_base: u64,
    iat_rva: u32,
) -> (u32, u32) {
    section.data.resize(align_up(section.data.len(), 4), 0);
    let stub_offset = section.data.len();
    // 2 bytes padding + FF 25 xx xx xx xx
    section.data.extend_from_slice(&[0x00, 0x00]);
    section.data.extend_from_slice(&[0xFF, 0x25]);
    let abs_addr = (image_base as u32).wrapping_add(iat_rva);
    section.data.extend_from_slice(&abs_addr.to_le_bytes());
    let base = section.virtual_address + stub_offset as u32;
    // Entry point is at the FF 25 (offset +2), abs addr field at +4
    (base + 2, base + 4)
}

/// Writes the x64 startup stub: `MOVABS RAX, [abs]; JMP RAX`.
/// Returns `(entry_point_rva, abs_addr_rva)`.
pub(super) fn write_startup_stub_x64(
    section: &mut SectionHeap,
    image_base: u64,
    iat_rva: u32,
) -> (u32, u32) {
    section.data.resize(align_up(section.data.len(), 4), 0);
    let stub_offset = section.data.len();
    // 2 bytes padding + 48 A1 xx*8 FF E0
    section.data.extend_from_slice(&[0x00, 0x00]);
    section.data.extend_from_slice(&[0x48, 0xA1]);
    let abs_addr = image_base + iat_rva as u64;
    section.data.extend_from_slice(&abs_addr.to_le_bytes());
    section.data.extend_from_slice(&[0xFF, 0xE0]);
    let base = section.virtual_address + stub_offset as u32;
    (base + 2, base + 4)
}

/// Rebuilds the `.reloc` section with a single base relocation entry for the
/// startup stub's absolute address field.
pub(super) fn rebuild_reloc(image: &mut PEImageDef, abs_addr_rva: u32, is_pe32_plus: bool) {
    let reloc_section = match image.sections.by_name_mut(".reloc") {
        Some(s) => s,
        None => return, // no .reloc section to rebuild
    };

    let page_rva = abs_addr_rva & !0xFFF;
    let page_offset = abs_addr_rva & 0xFFF;
    // Type 3 = IMAGE_REL_BASED_HIGHLOW (32-bit), type 10 = IMAGE_REL_BASED_DIR64
    let reloc_type: u16 = if is_pe32_plus { 10 } else { 3 };
    let entry = (reloc_type << 12) | (page_offset as u16);

    // Block: 4 page_rva + 4 block_size + 2 entry + 2 padding = 12 bytes
    let mut block = vec![0u8; 12];
    block[0..4].copy_from_slice(&page_rva.to_le_bytes());
    block[4..8].copy_from_slice(&12u32.to_le_bytes());
    block[8..10].copy_from_slice(&entry.to_le_bytes());
    // block[10..12] is already zero (IMAGE_REL_BASED_ABSOLUTE padding)

    reloc_section.data = block;
    reloc_section.virtual_size = 0;

    image.optional_header.data_directories.base_relocation_table = ImageDataDirectory {
        virtual_address: reloc_section.virtual_address,
        size: 12,
    };
}

/// An AnyCPU, IL only image holding just a placeholder cor20 header.
pub(super) fn new_image(kind: ModuleKind) -> PEImageDef {
    let mut characteristics =
        ImageFileCharacteristics::EXECUTABLE_IMAGE | ImageFileCharacteristics::LARGE_ADDRESS_AWARE;
    let (subsystem, image_base) = match kind {
        ModuleKind::Dll => {
            characteristics |= ImageFileCharacteristics::FILE_DLL;
            (ImageSubsystem::WindowsCui, 0x1000_0000)
        }
        ModuleKind::Console => (ImageSubsystem::WindowsCui, 0x40_0000),
        ModuleKind::Windows => (ImageSubsystem::WindowsGui, 0x40_0000),
    };
    let mut image = PEImageDef::new(
        ImageFileMachine::I386,
        characteristics,
        OptionalHeader::new_pe32(subsystem, image_base),
    );
    let text = image.new_section(
        ".text",
        SectionFlags::CNT_CODE | SectionFlags::MEM_EXECUTE | SectionFlags::MEM_READ,
    );
    let rva = text.add_data(&[0; ImageCor20Header::SIZE]) as u32;
    image.optional_header.data_directories.clr_runtime_header = ImageDataDirectory {
        virtual_address: rva,
        size: ImageCor20Header::SIZE as u32,
    };
    image
}

/// ReadyToRun images XOR the machine type with an OS specific value.
pub(super) fn native_machine(machine: ImageFileMachine) -> ImageFileMachine {
    const OS_XOR: [u16; 5] = [0x7B79, 0x4644, 0xADC4, 0x1993, 0x1992];
    if let ImageFileMachine::Other(value) = machine {
        for xor in OS_XOR {
            let candidate = ImageFileMachine::from_u16(value ^ xor);
            if !matches!(candidate, ImageFileMachine::Other(_)) {
                return candidate;
            }
        }
    }
    machine
}
