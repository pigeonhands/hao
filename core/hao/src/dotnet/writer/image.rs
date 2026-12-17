//! The top-level image-emission pipeline: assembles a [`ModuleWriter`]'s
//! metadata, heaps, method bodies and resources into a PE image, applies the
//! write hooks and optional strong-name signing, and exposes the public
//! [`Module`] write entry points.
//!
//! [`write_module_with_image`] reads as the list of phases it drives:
//! [`resolve_base_image`] → [`locate_content`] → build tables →
//! [`run_metadata_seam`] → [`assemble_section_data`] → [`patch_cor20`] →
//! [`assemble_pe_image`] → serialize + sign + image-bytes hooks.

use pewter::pe::{
    coff::ImageFileCharacteristics,
    definition::{align_up, PEImageDef},
    optional_header::data_directories::ImageDataDirectory,
    sections::cor20::{Cor20Flags, ImageCor20Header},
    sections::debug::DebugEntry,
};

use super::pe_layout::*;
#[cfg(feature = "signing")]
use super::signing;
use super::{err, ModuleWriter, WriterHook, WriterOptions};
use crate::error::{HaoError, Result};
use crate::Module;

/// Where the rebuilt metadata/body/resource payload goes inside the base image:
/// the CLR header's RVA, whether the image has an import table, and the offset
/// and RVA of the free space right after the COR20 header.
struct ContentLocation {
    cor20_rva: u32,
    has_imports: bool,
    content_offset: usize,
    section_rva: u32,
}

/// The assembled `.text` payload plus the RVAs and sizes the COR20 header needs
/// to point at it (and the reserved strong-name signature slot, if any).
struct SectionData {
    data: Vec<u8>,
    metadata_rva: u32,
    metadata_len: u32,
    resources_rva: u32,
    resources_len: u32,
    sign_slot: Option<(u32, u32)>,
    debug: Option<DebugPlacement>,
}

/// Where the debug directory and its CodeView `RSDS` blob were laid into the
/// section, so the PE's debug data directory can point at them (and the entry's
/// file pointer be filled in once the section's file offset is known).
struct DebugPlacement {
    /// RVA of the one-entry `IMAGE_DEBUG_DIRECTORY`.
    dir_rva: u32,
    /// Offset of that directory within the assembled section payload, so the
    /// entry's `PointerToRawData` can be patched after layout.
    dir_offset: usize,
    /// RVA of the `RSDS` blob the entry points at.
    blob_rva: u32,
}

/// Writes `module`, optionally onto a caller-supplied base PE image (as carried
/// by [`ModulePe`](crate::dotnet::module::ModulePe)); when `None`, the image the
/// module was loaded from is re-parsed, or a fresh one is built. `options`
/// carries the optional final-bytes hook (and future write tweaks).
pub(crate) fn write_module_with_image(
    module: &Module,
    base: Option<PEImageDef>,
    options: WriterOptions,
) -> Result<Vec<u8>> {
    Ok(write_module_and_pdb(module, base, options)?.0)
}

/// Like [`write_module_with_image`], but also returns a standalone Portable PDB
/// when `options` requested one ([`WriterOptions::emit_pdb`]) and some method
/// carries debug info. The PE bytes are identical either way.
pub(crate) fn write_module_and_pdb(
    module: &Module,
    base: Option<PEImageDef>,
    mut options: WriterOptions,
) -> Result<(Vec<u8>, Option<Vec<u8>>)> {
    let mut cor20 = module.cor20.clone();
    if !cor20.vtable_fixups.is_null() {
        return Err(err(
            "mixed mode assemblies (vtable fixups) are not supported",
        ));
    }

    let mut image = resolve_base_image(module, base)?;
    let loc = locate_content(&image)?;

    // Preserve RIDs only when asked and when the model still maps cleanly onto
    // the original tables; otherwise fall back to the normal rebuild.
    let preserve_rids = options.preserve_rids && super::preserve::preservable(module);
    let mut writer = ModuleWriter::new(module, loc.section_rva, preserve_rids);
    let security = writer.build()?;
    writer.finish_tables(security)?;

    // The Portable PDB depends only on the model's debug info and the method
    // RIDs just assigned, so build it now (before the metadata seam mutates the
    // PE-side tables). Its 20-byte id is echoed into the PE's debug directory.
    let pdb = match &options.pdb_path {
        Some(_) => writer.write_portable_pdb(0)?,
        None => None,
    };
    let debug_id = match (&options.pdb_path, &pdb) {
        (Some(path), Some((_, id))) => Some((*id, path.clone())),
        _ => None,
    };

    // Carry through any stream hao doesn't model, copied verbatim from the
    // original metadata root. Done before the seam so a hook can still adjust
    // the extra-stream list.
    if options.preserve_streams {
        writer
            .extra_streams
            .extend(super::preserve::unknown_streams(
                &module.image,
                &module.cor20,
            ));
    }
    run_metadata_seam(&mut writer, &mut options)?;

    let section = assemble_section_data(&mut writer, loc.section_rva, &options, debug_id.as_ref());
    patch_cor20(&mut cor20, &mut image, module, &writer, &section)?;
    assemble_pe_image(&mut image, &loc, &section.data)?;
    if let Some(placement) = &section.debug {
        apply_debug_directory(&mut image, placement);
    }

    let mut cor20_bytes = Vec::new();
    pewter::io::Writer::write(&mut cor20_bytes, &cor20).map_err(HaoError::PeError)?;
    image
        .write_at_rva(loc.cor20_rva, &cor20_bytes)
        .map_err(HaoError::PeError)?;
    image.strip_certificate();

    // The debug entry's file pointer needs the final layout. Serialize once to
    // resolve it, patch it into the section data, so the real write below (and
    // any strong-name re-serialize) carries the correct, hashed value.
    if let Some(placement) = &section.debug {
        let probe = image.write_file().map_err(HaoError::PeError)?;
        patch_debug_pointer(&mut image, &loc, placement, &probe)?;
    }

    let mut bytes = image.write_file().map_err(HaoError::PeError)?;

    // Strong-name sign over the serialized image, after the certificate and the
    // signature slot are already zero, then write the reversed signature in and
    // fix the checksum. Done before the hook, whose trailer must not be hashed.
    #[cfg(feature = "signing")]
    if let (Some((rva, _)), Some(key)) = (section.sign_slot, options.signing_key.as_ref()) {
        bytes = apply_strong_name(&mut image, bytes, rva, key, module)?;
    }

    for slot in options.hooks.iter_mut() {
        slot.as_mut().on_image_bytes(&mut bytes)?;
    }
    Ok((bytes, pdb.map(|(pdb_bytes, _id)| pdb_bytes)))
}

/// Picks the base PE image to write onto: a caller-supplied one, a fresh image
/// for a from-scratch module, or the re-parsed bytes the module was loaded from.
fn resolve_base_image(module: &Module, base: Option<PEImageDef>) -> Result<PEImageDef> {
    Ok(match base {
        Some(pe) => pe,
        None if module.image.is_empty() => new_image(module.kind),
        None => PEImageDef::parse(&module.image).map_err(HaoError::PeError)?,
    })
}

/// Locates the free space after the COR20 header inside the image's code
/// section, where the rebuilt metadata/body/resource payload will be written.
fn locate_content(image: &PEImageDef) -> Result<ContentLocation> {
    let cor20_rva = image
        .optional_header
        .data_directories
        .clr_runtime_header
        .virtual_address;
    let has_imports = !image
        .optional_header
        .data_directories
        .import_table
        .is_null();

    let code_va = image
        .sections
        .find_rva(cor20_rva as usize)
        .ok_or_else(|| err("CLR runtime header is not inside any section"))?
        .virtual_address;
    let content_offset = align_up((cor20_rva - code_va) as usize + ImageCor20Header::SIZE, 8);
    let section_rva = code_va + content_offset as u32;
    Ok(ContentLocation {
        cor20_rva,
        has_imports,
        content_offset,
        section_rva,
    })
}

/// The mid-build seam: the metadata rows and heaps are assembled but not yet
/// serialized. Every registered hook's `on_metadata` runs here, in order, then
/// the structural validator (unless disabled). Validation defaults on when a
/// hook is registered and off for a plain no-hook write; with neither a hook nor
/// forced validation the seam is skipped entirely and the output stays
/// byte-identical to the plain write path.
fn run_metadata_seam(writer: &mut ModuleWriter, options: &mut WriterOptions) -> Result<()> {
    let run_validation = options.validation.unwrap_or(!options.hooks.is_empty());
    if !options.hooks.is_empty() || run_validation {
        let mut edit = writer.metadata_edit();
        for slot in options.hooks.iter_mut() {
            slot.as_mut().on_metadata(&mut edit)?;
        }
        if run_validation {
            edit.validate()?;
        }
    }
    Ok(())
}

/// Lays out the `.text` section payload — code, field data, resources, then the
/// serialized metadata — and reserves a zeroed strong-name signature slot after
/// it, returning the RVAs/sizes the COR20 header needs.
fn assemble_section_data(
    writer: &mut ModuleWriter,
    section_rva: u32,
    options: &WriterOptions,
    debug_id: Option<&([u8; 20], String)>,
) -> SectionData {
    let mut data = std::mem::take(&mut writer.code);
    data.resize(align_up(data.len(), 8), 0);
    data.extend_from_slice(&writer.field_data);
    data.resize(align_up(data.len(), 8), 0);

    let resources_rva = section_rva + data.len() as u32;
    let resources_len = writer.resources.len() as u32;
    data.extend_from_slice(&writer.resources);
    data.resize(align_up(data.len(), 4), 0);

    let metadata = writer.metadata();
    let metadata_rva = section_rva + data.len() as u32;
    let metadata_len = metadata.len() as u32;
    data.extend_from_slice(&metadata);

    let sign_slot = reserve_sign_slot(&mut data, section_rva, options);
    let debug = debug_id.map(|(id, path)| place_debug_directory(&mut data, section_rva, id, path));

    SectionData {
        data,
        metadata_rva,
        metadata_len,
        resources_rva,
        resources_len,
        sign_slot,
        debug,
    }
}

/// Appends a CodeView `RSDS` blob and a one-entry `IMAGE_DEBUG_DIRECTORY` to the
/// section payload, so a debugger can find the matching Portable PDB. The 20-byte
/// PDB `id` splits into the RSDS GUID (first 16 bytes) and the directory entry's
/// timestamp (last 4) — the pairing a debugger matches against the `.pdb`. The
/// entry's `PointerToRawData` is left 0 and filled in by [`apply_debug_directory`]
/// once the section's file offset is known.
fn place_debug_directory(
    data: &mut Vec<u8>,
    section_rva: u32,
    id: &[u8; 20],
    path: &str,
) -> DebugPlacement {
    data.resize(align_up(data.len(), 4), 0);
    let blob_rva = section_rva + data.len() as u32;
    data.extend_from_slice(b"RSDS");
    data.extend_from_slice(&id[0..16]); // GUID
    data.extend_from_slice(&1u32.to_le_bytes()); // age
    data.extend_from_slice(path.as_bytes());
    data.push(0);
    let blob_len = section_rva + data.len() as u32 - blob_rva;

    data.resize(align_up(data.len(), 4), 0);
    let dir_offset = data.len();
    let dir_rva = section_rva + dir_offset as u32;
    data.extend_from_slice(&0u32.to_le_bytes()); // characteristics
    data.extend_from_slice(&u32::from_le_bytes([id[16], id[17], id[18], id[19]]).to_le_bytes()); // timestamp
    data.extend_from_slice(&0u16.to_le_bytes()); // major version
    data.extend_from_slice(&0u16.to_le_bytes()); // minor version
    data.extend_from_slice(&2u32.to_le_bytes()); // type: CodeView
    data.extend_from_slice(&blob_len.to_le_bytes()); // size of data
    data.extend_from_slice(&blob_rva.to_le_bytes()); // address of raw data (RVA)
    data.extend_from_slice(&0u32.to_le_bytes()); // pointer to raw data (patched later)

    DebugPlacement {
        dir_rva,
        dir_offset,
        blob_rva,
    }
}

/// Points the PE's debug data directory at the laid-out `IMAGE_DEBUG_DIRECTORY`.
/// The entry's `PointerToRawData` is filled in separately by
/// [`patch_debug_pointer`], once the section's file offset is known.
fn apply_debug_directory(image: &mut PEImageDef, placement: &DebugPlacement) {
    image.optional_header.data_directories.debug = ImageDataDirectory {
        virtual_address: placement.dir_rva,
        size: DebugEntry::SIZE as u32,
    };
}

/// Fills in the debug entry's `PointerToRawData` by patching the section's own
/// data (so a later strong-name re-serialize keeps it, and the field stays in
/// the signed hash). `probe` is a provisional serialization used only to resolve
/// the RSDS blob's RVA to a file offset.
fn patch_debug_pointer(
    image: &mut PEImageDef,
    loc: &ContentLocation,
    placement: &DebugPlacement,
    probe: &[u8],
) -> Result<()> {
    let parsed = crate::io::PEFile::parse(probe).map_err(HaoError::PeError)?;
    let blob_file = parsed
        .rva_to_offset(placement.blob_rva)
        .ok_or_else(|| err("debug RSDS blob RVA is unmapped"))? as u32;

    let section = image
        .sections
        .find_rva_mut(loc.cor20_rva as usize)
        .ok_or_else(|| err("CLR runtime header section disappeared"))?;
    // The entry sits at content_offset + dir_offset in the section; its
    // PointerToRawData is the last (4-byte) field, 24 bytes in.
    let field = loc.content_offset + placement.dir_offset + 24;
    if field + 4 <= section.data.len() {
        section.data[field..field + 4].copy_from_slice(&blob_file.to_le_bytes());
    }
    Ok(())
}

/// Reserves a zeroed strong-name signature slot after the metadata (the CLR
/// locates it by RVA, so its position in the section is free). It is signed over
/// as zero, matching how the loader re-zeroes it to verify. Returns the slot's
/// `(rva, size)`, or `None` when no signing key is set.
#[cfg(feature = "signing")]
fn reserve_sign_slot(
    data: &mut Vec<u8>,
    section_rva: u32,
    options: &WriterOptions,
) -> Option<(u32, u32)> {
    options.signing_key.as_ref().map(|key| {
        data.resize(align_up(data.len(), 4), 0);
        let rva = section_rva + data.len() as u32;
        data.resize(data.len() + key.signature_len(), 0);
        (rva, key.signature_len() as u32)
    })
}

/// Without the `signing` feature there is never a signature slot to reserve.
#[cfg(not(feature = "signing"))]
fn reserve_sign_slot(
    _data: &mut [u8],
    _section_rva: u32,
    _options: &WriterOptions,
) -> Option<(u32, u32)> {
    None
}

/// Points the COR20 header at the freshly laid-out metadata, resources and
/// signature slot, refreshes its flags, demotes any native (IL+native) header
/// to IL-only, and resolves the managed entry-point token.
fn patch_cor20(
    cor20: &mut ImageCor20Header,
    image: &mut PEImageDef,
    module: &Module,
    writer: &ModuleWriter,
    section: &SectionData,
) -> Result<()> {
    cor20.metadata = ImageDataDirectory {
        virtual_address: section.metadata_rva,
        size: section.metadata_len,
    };
    cor20.resources = if section.resources_len > 0 {
        ImageDataDirectory {
            virtual_address: section.resources_rva,
            size: section.resources_len,
        }
    } else {
        ImageDataDirectory::default()
    };
    cor20.flags.remove(Cor20Flags::STRONG_NAME_SIGNED);
    if let Some((rva, size)) = section.sign_slot {
        cor20.strong_name_signature = ImageDataDirectory {
            virtual_address: rva,
            size,
        };
        cor20.flags.insert(Cor20Flags::STRONG_NAME_SIGNED);
    } else {
        // Not re-signing: the rebuilt metadata invalidates any existing
        // signature, and the original directory (inherited from the base image)
        // can point past the rebuilt section. Strip it so the directory never
        // dangles — the `signing` feature is what produces a valid signature.
        cor20.strong_name_signature = ImageDataDirectory::default();
    }
    if !cor20.managed_native_header.is_null() {
        cor20.managed_native_header = ImageDataDirectory::default();
        cor20.flags.remove(Cor20Flags::IL_LIBRARY);
        cor20.flags.insert(Cor20Flags::IL_ONLY);
        image.coff_header.machine = native_machine(image.coff_header.machine);
        let dirs = &mut image.optional_header.data_directories;
        dirs.exception_table = ImageDataDirectory::default();
        if image.optional_header.windows_specific_fields.is_pe32_plus() {
            dirs.base_relocation_table = ImageDataDirectory::default();
        }
    }
    if !cor20.flags.contains(Cor20Flags::NATIVE_ENTRYPOINT) {
        cor20.entrypoint_token_or_rva = match &module.entry_point {
            Some(m) => 0x0600_0000 | writer.method_rid(m)?,
            None if cor20.entrypoint_token_or_rva >> 24 == 0x26 => cor20.entrypoint_token_or_rva,
            None => 0,
        };
    }
    Ok(())
}

/// Splices the assembled payload into the code section, rebuilds the import
/// directory and entry-point startup stub, pushes any now-overlapping sections
/// forward, and fixes the affected data directories and `.reloc` relocation.
fn assemble_pe_image(image: &mut PEImageDef, loc: &ContentLocation, data: &[u8]) -> Result<()> {
    let is_pe32_plus = image.optional_header.windows_specific_fields.is_pe32_plus();
    let is_dll = image
        .coff_header
        .characteristics
        .contains(ImageFileCharacteristics::FILE_DLL);
    let section = image
        .sections
        .find_rva_mut(loc.cor20_rva as usize)
        .ok_or_else(|| err("CLR runtime header section disappeared"))?;
    section.virtual_size = 0;
    section.data.truncate(loc.content_offset);
    section.data.extend_from_slice(data);
    let import_dir_rva = if loc.has_imports {
        Some(rebuild_imports(section, is_pe32_plus, is_dll))
    } else {
        None
    };

    // Write the PE entry point startup stub (JMP to _Cor{Exe,Dll}Main via IAT).
    // The original stub lived near the end of .text and was destroyed by the
    // truncation above. Rebuild it after the import directory, matching dnlib's
    // ModuleWriter layout.
    let has_entry = image.optional_header.standard_fields.address_of_entry_point != 0;
    let stub_info = if loc.has_imports && has_entry {
        let image_base = image.optional_header.windows_specific_fields.image_base();
        let iat_rva = section.virtual_address; // IAT is at the start of the section
        let (entry_rva, abs_addr_rva) = if is_pe32_plus {
            write_startup_stub_x64(section, image_base, iat_rva)
        } else {
            write_startup_stub_x86(section, image_base, iat_rva)
        };
        image.optional_header.standard_fields.address_of_entry_point = entry_rva;
        Some(abs_addr_rva)
    } else {
        None
    };

    // Fix section overlaps: the modified .text section may now be larger than
    // the original, causing it to overlap .rsrc, .reloc, etc. Walk sections in
    // VA order and push any that overlap forward, then adjust data directories
    // whose RVAs fall in moved sections.
    let section_alignment = image.section_alignment();
    fix_section_overlaps(image, section_alignment);

    image.optional_header.data_directories.debug = ImageDataDirectory::default();
    if let Some(import_rva) = import_dir_rva {
        let entry_size = if is_pe32_plus { 8usize } else { 4 };
        let iat_va = image
            .sections
            .find_rva(loc.cor20_rva as usize)
            .ok_or_else(|| err("CLR runtime header section disappeared"))?
            .virtual_address;
        image.optional_header.data_directories.import_table = ImageDataDirectory {
            virtual_address: import_rva,
            size: 40,
        };
        image.optional_header.data_directories.ita = ImageDataDirectory {
            virtual_address: iat_va,
            size: (entry_size * 2) as u32,
        };
    }

    // Rebuild the .reloc section with a relocation for the startup stub.
    if let Some(abs_addr_rva) = stub_info {
        rebuild_reloc(image, abs_addr_rva, is_pe32_plus);
    }
    Ok(())
}

/// The file offset of the 4-byte optional-header checksum field.
#[cfg(feature = "signing")]
fn checksum_offset(image: &PEImageDef) -> usize {
    // e_lfanew + "PE\0\0" (4) + COFF header (20) + 64 bytes into the optional
    // header, where CheckSum sits in both PE32 and PE32+.
    image.dos_header.e_lfanew as usize + 4 + 20 + 64
}

/// Signs the already-serialized `bytes` (or delay-signs) and returns the final
/// image. The strong-name hash excludes the checksum field, the stripped
/// certificate directory and the zeroed signature slot; the signature is stored
/// byte-reversed at `rva` and the PE checksum recomputed over the result.
#[cfg(feature = "signing")]
fn apply_strong_name(
    image: &mut PEImageDef,
    mut bytes: Vec<u8>,
    rva: u32,
    key: &signing::SnkKey,
    module: &Module,
) -> Result<Vec<u8>> {
    use pewter::pe::definition::pe_checksum;

    let checksum_at = checksum_offset(image);
    if checksum_at + 4 > bytes.len() {
        return Err(err("checksum field is outside the image"));
    }

    if key.can_sign() {
        // Hash the image with the checksum field zeroed (the slot is already
        // zero and the certificate already stripped), then sign.
        let mut to_hash = bytes;
        to_hash[checksum_at..checksum_at + 4].fill(0);
        let alg_id = module
            .assembly
            .as_ref()
            .map_or(0x8004, |a| a.get().hash_alg_id);
        let signature = key.sign(signing::SnHash::from_alg_id(alg_id), &to_hash)?;

        let mut reversed = signature;
        reversed.reverse();
        image
            .write_at_rva(rva, &reversed)
            .map_err(HaoError::PeError)?;
        bytes = image.write_file().map_err(HaoError::PeError)?;
    }

    // Recompute the checksum over the final bytes (the loader checks it even on
    // a delay-signed image).
    let checksum = pe_checksum(&bytes, checksum_at);
    bytes[checksum_at..checksum_at + 4].copy_from_slice(&checksum.to_le_bytes());
    Ok(bytes)
}

/// The result of a [`write_with_debug`](Module::write_with_debug): the PE image
/// and, when a Portable PDB was requested and some method carried debug info,
/// its bytes.
#[derive(Debug, Clone)]
pub struct WriteOutput {
    /// The written PE image bytes (identical to what [`write`](Module::write)
    /// would produce).
    pub pe: Vec<u8>,
    /// The standalone Portable PDB bytes, if one was emitted.
    pub pdb: Option<Vec<u8>>,
}

impl Module {
    /// Writes the module to a new PE image based on the one it was loaded from.
    pub fn write(&self) -> Result<Vec<u8>> {
        self.write_with_options(WriterOptions::default())
    }

    /// Writes the module and, when `options` requested one via
    /// [`emit_pdb`](WriterOptions::emit_pdb), a standalone Portable PDB carrying
    /// the methods' debug info. The PE bytes match [`write_with_options`](Self::write_with_options).
    pub fn write_with_debug(&self, options: WriterOptions) -> Result<WriteOutput> {
        let (pe, pdb) = write_module_and_pdb(self, None, options)?;
        Ok(WriteOutput { pe, pdb })
    }

    /// Writes the module with the given [`WriterOptions`]. `Default` behaves
    /// exactly like [`write`](Self::write).
    pub fn write_with_options(&self, options: WriterOptions) -> Result<Vec<u8>> {
        write_module_with_image(self, None, options)
    }

    /// Writes the module, letting `hook` transform the final bytes (e.g. append
    /// a tamper-detection trailer).
    pub fn write_with_hook(&self, hook: &mut dyn WriterHook) -> Result<Vec<u8>> {
        self.write_with_options(WriterOptions::default().with_hook(hook))
    }

    /// Writes the module and saves it to `path`, replacing any existing file.
    pub fn write_to_path(&self, path: impl AsRef<std::path::Path>) -> Result<()> {
        let data = self.write()?;
        std::fs::write(path, data).map_err(HaoError::IoError)
    }
}
