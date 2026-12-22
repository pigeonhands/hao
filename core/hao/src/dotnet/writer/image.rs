//! The top-level image-emission pipeline: assembles a [`ModuleWriter`]'s
//! metadata, heaps, method bodies and resources into a PE image, applies the
//! write hooks and optional strong-name signing, and exposes the public
//! [`Module`] write entry points.
//!
//! [`write_module_with_image`] reads as the list of phases it drives:
//! [`resolve_base_image`] → [`locate_content`] → build tables →
//! [`run_metadata_seam`] → [`assemble_section_data`] → [`patch_cor20`] →
//! [`assemble_pe_image`] → serialize + sign + image-bytes hooks. The payload is
//! assembled directly in the code section, and the image is serialized once;
//! the one field that needs the final file layout is patched afterwards
//! ([`patch_debug_pointer`]).

use pewter::pe::{
    coff::{CoffFileHeader, ImageFileCharacteristics},
    definition::{align_up, pe_checksum, PEImageDef, SectionDefinitions, SectionHeap},
    optional_header::data_directories::ImageDataDirectory,
    sections::cor20::{Cor20Flags, ImageCor20Header},
    sections::debug::{CodeViewPdb70, DebugEntry, DebugType},
};

use super::pe_layout::*;
#[cfg(feature = "signing")]
use super::signing;
use super::{err, ImageBytesPhase, ModuleWriter, WriterHook, WriterOptions};
use crate::dotnet::md::MDToken;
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

/// Where the parts of the assembled `.text` payload are, as the RVAs and sizes
/// the COR20 header needs to point at them (and the reserved strong-name
/// signature slot, if any).
struct SectionLayout {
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
    module.load_unread_bodies()?;
    let mut cor20 = module.cor20.clone();
    if !cor20.vtable_fixups.is_null() {
        return Err(err(
            "mixed mode assemblies (vtable fixups) are not supported",
        ));
    }
    if cor20.flags.contains(Cor20Flags::NATIVE_ENTRYPOINT) {
        // The entry point is then a native code RVA inside the section the
        // rewrite rebuilds, so it would point into unrelated data.
        return Err(err(
            "images with a native entry point (COR20 NATIVE_ENTRYPOINT) are not supported",
        ));
    }

    let mut image = resolve_base_image(module, base)?;
    let loc = locate_content(&image)?;
    clear_old_content(&mut image, &loc)?;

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
        Some(_) => {
            let entry_point = match &module.entry_point {
                Some(method) => MDToken::new(MDToken::METHOD_DEF, writer.method_rid(method)?).raw(),
                None => 0,
            };
            writer.write_portable_pdb(entry_point)?
        }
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

    let section =
        assemble_section_data(&mut writer, &mut image, &loc, &options, debug_id.as_ref())?;
    patch_cor20(&mut cor20, &mut image, module, &writer, &section)?;
    drop(writer);
    assemble_pe_image(&mut image, &loc)?;
    if let Some(placement) = &section.debug {
        apply_debug_directory(&mut image, placement);
    }

    let mut cor20_bytes = Vec::new();
    pewter::io::Writer::write(&mut cor20_bytes, &cor20).map_err(HaoError::PeError)?;
    image
        .write_at_rva(loc.cor20_rva, &cor20_bytes)
        .map_err(HaoError::PeError)?;
    image.strip_certificate();

    let mut bytes = image.write_file().map_err(HaoError::PeError)?;
    // Before signing, so the signature covers the patched field.
    if let Some(placement) = &section.debug {
        patch_debug_pointer(&mut bytes, placement)?;
    }
    drop(image);

    // Strong-name sign the serialized image (the certificate is stripped and
    // the slot reserved as zero), then let each hook edit the bytes. A hook
    // that changes signed content (headers, section data) gets the image
    // re-signed before the next hook sees it; appending a trailer after the
    // last section leaves the signature, which doesn't cover it, alone.
    #[cfg(feature = "signing")]
    let mut signer = match (section.sign_slot, options.signing_key.as_ref()) {
        (Some((rva, _)), Some(key)) => {
            let public_key = module
                .assembly
                .as_ref()
                .map(|a| a.get().public_key.clone())
                .unwrap_or_default();
            let mut signer = signing::StrongNameSigner::new(key, &public_key, rva);
            signer.sign(&mut bytes)?;
            Some(signer)
        }
        _ => None,
    };

    // Run the image-bytes hooks in phase order: every Normal hook, then every
    // Trailer hook. A trailer hook captures all preceding bytes, so it must run
    // after any in-place edit; within a phase, registration order is preserved.
    for phase in [ImageBytesPhase::Normal, ImageBytesPhase::Trailer] {
        for slot in options.hooks.iter_mut() {
            if slot.as_mut().image_bytes_phase() != phase {
                continue;
            }
            slot.as_mut().on_image_bytes(&mut bytes)?;
            #[cfg(feature = "signing")]
            if let Some(signer) = signer.as_mut() {
                signer.resign_if_changed(&mut bytes)?;
            }
        }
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

/// Drops the code section's content after the COR20 header, which the rebuilt
/// payload replaces.
fn clear_old_content(image: &mut PEImageDef, loc: &ContentLocation) -> Result<()> {
    let section = code_section(&mut image.sections, loc)?;
    section.virtual_size = 0;
    section.data.resize(loc.content_offset, 0);
    section.data.shrink_to_fit();
    Ok(())
}

/// The section holding the COR20 header, which the payload is written into.
fn code_section<'i>(
    sections: &'i mut SectionDefinitions,
    loc: &ContentLocation,
) -> Result<&'i mut SectionHeap> {
    sections
        .find_rva_mut(loc.cor20_rva as usize)
        .ok_or_else(|| err("CLR runtime header section disappeared"))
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

/// Appends the payload to the code section — code, field data, resources, then
/// the serialized metadata — and reserves a zeroed strong-name signature slot
/// after it, returning the RVAs/sizes the COR20 header needs. Takes the
/// writer's buffers, releasing each as soon as it is copied.
fn assemble_section_data(
    writer: &mut ModuleWriter,
    image: &mut PEImageDef,
    loc: &ContentLocation,
    options: &WriterOptions,
    debug_id: Option<&([u8; 20], String)>,
) -> Result<SectionLayout> {
    /// Room for the alignment gaps, signature slot, debug directory, import
    /// block and startup stub around the payload proper. Only a hint: the
    /// section grows if they need more.
    const TRAILING_CONTENT: usize = 0x1000;

    let section = code_section(&mut image.sections, loc)?;
    // `content_offset` is 8-aligned, so aligning an offset in the section
    // aligns it in the payload too.
    let section_va = section.virtual_address;
    let data = &mut section.data;

    let code = std::mem::take(&mut writer.code);
    let field_data = std::mem::take(&mut writer.field_data);
    let resources = std::mem::take(&mut writer.resources);
    let metadata = writer.take_metadata();
    let metadata_len = metadata.len();
    data.reserve_exact(
        code.len() + field_data.len() + resources.len() + metadata_len + TRAILING_CONTENT,
    );

    data.extend_from_slice(&code);
    drop(code);
    data.resize(align_up(data.len(), 8), 0);
    data.extend_from_slice(&field_data);
    drop(field_data);
    data.resize(align_up(data.len(), 8), 0);

    let resources_rva = section_va + data.len() as u32;
    let resources_len = resources.len() as u32;
    data.extend_from_slice(&resources);
    drop(resources);
    data.resize(align_up(data.len(), 4), 0);

    let metadata_rva = section_va + data.len() as u32;
    let metadata_start = data.len();
    metadata.write_to(data)?;
    debug_assert_eq!(data.len() - metadata_start, metadata_len);
    let metadata_len = metadata_len as u32;

    let sign_slot = reserve_sign_slot(data, section_va, options);
    let debug = debug_id
        .map(|(id, path)| place_debug_directory(data, section_va, id, path))
        .transpose()?;

    Ok(SectionLayout {
        metadata_rva,
        metadata_len,
        resources_rva,
        resources_len,
        sign_slot,
        debug,
    })
}

/// Appends a CodeView `RSDS` blob and a one-entry `IMAGE_DEBUG_DIRECTORY` to the
/// section, so a debugger can find the matching Portable PDB. The 20-byte
/// PDB `id` splits into the RSDS GUID (first 16 bytes) and the directory entry's
/// timestamp (last 4) — the pairing a debugger matches against the `.pdb`. The
/// entry's version marks it as naming a Portable PDB rather than a Windows one.
/// Its `PointerToRawData` is left 0 and filled in by [`patch_debug_pointer`]
/// once the section's file offset is known.
fn place_debug_directory(
    data: &mut Vec<u8>,
    section_va: u32,
    id: &[u8; 20],
    path: &str,
) -> Result<DebugPlacement> {
    use pewter::io::Writer;

    let guid: [u8; 16] = id[0..16].try_into().expect("a PDB id is 20 bytes");
    let stamp = u32::from_le_bytes(id[16..20].try_into().expect("a PDB id is 20 bytes"));
    let codeview = CodeViewPdb70::portable_pdb(guid, path);

    data.resize(align_up(data.len(), 4), 0);
    let blob_rva = section_va + data.len() as u32;
    data.write(&codeview).map_err(HaoError::PeError)?;

    data.resize(align_up(data.len(), 4), 0);
    let dir_rva = section_va + data.len() as u32;
    let entry = DebugEntry {
        time_date_stamp: stamp,
        major_version: DebugEntry::PORTABLE_PDB_MAJOR_VERSION,
        minor_version: DebugEntry::PORTABLE_PDB_MINOR_VERSION,
        debug_type: DebugType::CodeView,
        size_of_data: codeview.size() as u32,
        address_of_raw_data: blob_rva,
        ..Default::default()
    };
    data.write(&entry).map_err(HaoError::PeError)?;

    Ok(DebugPlacement { dir_rva, blob_rva })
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

/// Fills in the debug entry's `PointerToRawData` in the serialized image, where
/// the headers give the file offset of the RSDS blob, and refreshes the PE
/// checksum if the image carries one.
fn patch_debug_pointer(bytes: &mut [u8], placement: &DebugPlacement) -> Result<()> {
    let file = crate::io::PEFile::parse(bytes).map_err(HaoError::PeError)?;
    let file_offset = |rva: u32| {
        file.rva_to_offset(rva)
            .ok_or_else(|| err("debug directory is not mapped from the file"))
    };
    let blob = file_offset(placement.blob_rva)? as u32;
    let field = file_offset(placement.dir_rva)? + DebugEntry::POINTER_TO_RAW_DATA_OFFSET;
    let has_checksum = file
        .optional_header
        .as_ref()
        .is_some_and(|header| header.windows_specific_fields.check_sum() != 0);
    // `CheckSum` is 64 bytes into the optional header, which follows the 4-byte
    // signature and the COFF header.
    let checksum = file.dos_header.e_lfanew as usize + 4 + CoffFileHeader::SIZE + 64;

    bytes[field..field + 4].copy_from_slice(&blob.to_le_bytes());
    if has_checksum {
        let value = pe_checksum(bytes, checksum);
        bytes[checksum..checksum + 4].copy_from_slice(&value.to_le_bytes());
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
    section_va: u32,
    options: &WriterOptions,
) -> Option<(u32, u32)> {
    options.signing_key.as_ref().map(|key| {
        data.resize(align_up(data.len(), 4), 0);
        let rva = section_va + data.len() as u32;
        data.resize(data.len() + key.signature_len(), 0);
        (rva, key.signature_len() as u32)
    })
}

/// Without the `signing` feature there is never a signature slot to reserve.
#[cfg(not(feature = "signing"))]
fn reserve_sign_slot(
    _data: &mut [u8],
    _section_va: u32,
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
    section: &SectionLayout,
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
    // `write_module_and_pdb` refuses NATIVE_ENTRYPOINT, so this is a token.
    cor20.entrypoint_token_or_rva = match &module.entry_point {
        Some(m) => MDToken::new(MDToken::METHOD_DEF, writer.method_rid(m)?).raw(),
        None if MDToken::from(cor20.entrypoint_token_or_rva).table() == MDToken::FILE => {
            cor20.entrypoint_token_or_rva
        }
        None => 0,
    };
    Ok(())
}

/// Rebuilds the import directory and entry-point startup stub after the payload
/// in the code section, pushes any now-overlapping sections forward, and fixes
/// the affected data directories and `.reloc` relocation.
fn assemble_pe_image(image: &mut PEImageDef, loc: &ContentLocation) -> Result<()> {
    let is_pe32_plus = image.optional_header.windows_specific_fields.is_pe32_plus();
    let is_dll = image
        .coff_header
        .characteristics
        .contains(ImageFileCharacteristics::FILE_DLL);
    let entry_size = if is_pe32_plus { 8u32 } else { 4 };
    let original_iat = image.optional_header.data_directories.ita.virtual_address;
    let section = code_section(&mut image.sections, loc)?;
    // Reuse the conventional IAT slot at the section start only when the
    // original image put it there and the COR20 header doesn't share those
    // bytes; otherwise the IAT goes into the rebuilt import block.
    let iat_at_section_start = original_iat == section.virtual_address
        && loc.cor20_rva >= section.virtual_address + entry_size * 2;
    let imports = if loc.has_imports {
        Some(rebuild_imports(
            section,
            is_pe32_plus,
            is_dll,
            iat_at_section_start,
        ))
    } else {
        None
    };

    // Write the PE entry point startup stub (JMP to _Cor{Exe,Dll}Main via IAT).
    // The original stub lived near the end of .text and was destroyed by the
    // truncation above. Rebuild it right after the import directory.
    let has_entry = image.optional_header.standard_fields.address_of_entry_point != 0;
    let stub_info = if imports.is_some() && has_entry {
        let image_base = image.optional_header.windows_specific_fields.image_base();
        let iat_rva = imports.as_ref().map_or(0, |i| i.iat_rva);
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
    if let Some(imports) = imports {
        // The import section is the stub section, which never moves.
        image.optional_header.data_directories.import_table = ImageDataDirectory {
            virtual_address: imports.directory_rva,
            size: 40,
        };
        image.optional_header.data_directories.ita = ImageDataDirectory {
            virtual_address: imports.iat_rva,
            size: entry_size * 2,
        };
    }

    // Rebuild the .reloc section with a relocation for the startup stub.
    if let Some(abs_addr_rva) = stub_info {
        rebuild_reloc(image, abs_addr_rva, is_pe32_plus);
    }
    Ok(())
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
    ///
    /// Method bodies skipped at load
    /// ([`skip_method_bodies`](crate::dotnet::module::ModuleLoadOptions::skip_method_bodies))
    /// and not read since are read first, so they are written back.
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
