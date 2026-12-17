//! RID-preservation support for the writer's `preserve` mode.
//!
//! The writer derives every token from the sequential RID each entry is assigned
//! as it is registered (`Rids::add`), and [`build`](super::ModuleWriter::build)
//! registers and emits every table in one walk order. In preserve mode that walk
//! is driven in **original-RID order** instead, so each entry lands back at its
//! original RID and every coded token lines up unchanged.
//!
//! That only reproduces the input when the model still matches what was read:
//! each table's preserve-order emission must place every entry at
//! `rid == position + 1` (a dense `1..=N` with no gaps, additions, or
//! cross-parent moves). [`preservable`] checks exactly that, mirroring the
//! emission order [`build`](super::ModuleWriter::build) uses; when it is false
//! the writer silently falls back to its normal rebuild.

use pewter::pe::sections::cor20::ImageCor20Header;

use crate::dotnet::entries::*;
use crate::dotnet::md::metadata_header::MetadataHeader;
use crate::io::PEImage;
use crate::Module;

/// The metadata streams hao models and rebuilds itself; everything else is
/// carried through verbatim by [`unknown_streams`].
const MODELLED_STREAMS: [&str; 6] = ["#~", "#-", "#Strings", "#US", "#Blob", "#GUID"];

/// Reads back the streams hao doesn't model (an embedded `#Pdb`, an obfuscator's
/// private stream) from the original image's metadata root, so preserve mode can
/// copy them into the output a plain rebuild would otherwise drop.
///
/// Best-effort: the metadata root is self-describing, so this re-parses the
/// stream directory straight from the module's original image bytes (no reader
/// state is needed, and the original image — not any caller-supplied base — is
/// the authoritative source). A stream that can't be located or read is skipped
/// rather than failing the write, and the first header to claim a name wins
/// (matching the reader's dedupe).
///
/// The copy is a faithful byte image, which is exactly right for an opaque
/// stream. A stream that encodes offsets into the heaps or tables keeps its bytes
/// but not its referents if the rebuild moved them — byte-stable heaps (a later
/// step) are needed for that.
pub(super) fn unknown_streams(
    image_bytes: &[u8],
    cor20: &ImageCor20Header,
) -> Vec<(String, Vec<u8>)> {
    let mut out: Vec<(String, Vec<u8>)> = Vec::new();

    let md_rva = cor20.metadata.virtual_address;
    if md_rva == 0 {
        return out;
    }
    let Ok(image) = PEImage::load_bytes(image_bytes) else {
        return out;
    };
    let Ok(mut header_reader) = image.create_reader(md_rva, None) else {
        return out;
    };
    let Ok(header) = MetadataHeader::from_reader(&mut header_reader) else {
        return out;
    };

    for sh in &header.streams {
        let name = sh.name.as_ref();
        if MODELLED_STREAMS.contains(&name) || out.iter().any(|(seen, _)| seen == name) {
            continue;
        }
        let Some(stream_rva) = md_rva.checked_add(sh.offset) else {
            continue;
        };
        let size = sh.stream_size as usize;
        let Ok(mut reader) = image.create_reader(stream_rva, Some(size)) else {
            continue;
        };
        let Ok(bytes) = reader.read_slice(size) else {
            continue;
        };
        out.push((name.to_owned(), bytes.to_vec()));
    }
    out
}

/// The module's types in the order preserve mode emits them: ascending original
/// RID.
pub(super) fn ordered_types(module: &Module) -> Vec<Entry<TypeDef>> {
    let mut types = module.all_types();
    types.sort_by_key(|t| t.rid());
    types
}

/// `entries` cloned into preserve-mode emission order (ascending original RID)
/// when `preserve`, else left in their existing order.
pub(super) fn order<T>(entries: &[Entry<T>], preserve: bool) -> Vec<Entry<T>> {
    let mut out = entries.to_vec();
    if preserve {
        out.sort_by_key(|e| e.rid());
    }
    out
}

/// Whether writing `module` can keep the primary tables' original RIDs: each
/// table's preserve-order emission must land every entry at `rid == position+1`.
///
/// Covers the tables whose tokens outside artifacts reference — TypeDef, Field,
/// Method, Param, Property, Event and the reference tables. Satellite tables
/// (CustomAttribute, Constant, …) and GenericParam are always rebuilt
/// consistently but are not RID-stable; they are effectively never referenced by
/// token across a round-trip.
pub(super) fn preservable(module: &Module) -> bool {
    let types = ordered_types(module);
    if !is_identity(types.iter().map(|t| t.rid())) {
        return false;
    }

    // Coupled child tables, walked parent-by-parent in the same order `build`
    // registers them (types in RID order; each parent's children in their stored
    // order; a method's params sorted by sequence).
    let mut field_rids = Vec::new();
    let mut method_rids = Vec::new();
    let mut param_rids = Vec::new();
    let mut property_rids = Vec::new();
    let mut event_rids = Vec::new();
    for ty in &types {
        let ty = ty.get();
        field_rids.extend(ty.fields.iter().map(|f| f.rid()));
        for m in &ty.methods {
            method_rids.push(m.rid());
            let method = m.get();
            let mut params: Vec<&Entry<Param>> = method.params.iter().collect();
            params.sort_by_key(|p| p.get().sequence);
            param_rids.extend(params.iter().map(|p| p.rid()));
        }
        property_rids.extend(ty.properties.iter().map(|p| p.rid()));
        event_rids.extend(ty.events.iter().map(|e| e.rid()));
    }
    if !is_identity(field_rids.into_iter())
        || !is_identity(method_rids.into_iter())
        || !is_identity(param_rids.into_iter())
        || !is_identity(property_rids.into_iter())
        || !is_identity(event_rids.into_iter())
    {
        return false;
    }

    // Independent reference tables: emitted sorted by RID, so the set must be a
    // dense `1..=N`.
    dense(&module.type_refs)
        && dense(&module.type_specs)
        && dense(&module.member_refs)
        && dense(&module.method_specs)
        && dense(&module.module_refs)
        && dense(&module.assembly_refs)
        && dense(&module.files)
        && dense(&module.exported_types)
}

/// Whether `rids` is exactly `1, 2, 3, …` in order — i.e. the i-th emitted entry
/// has RID `i + 1`.
fn is_identity(rids: impl Iterator<Item = u32>) -> bool {
    rids.enumerate().all(|(i, rid)| rid as usize == i + 1)
}

/// Whether the entries' RIDs form a dense `1..=N` set (order-independent).
fn dense<T>(entries: &[Entry<T>]) -> bool {
    let mut rids: Vec<u32> = entries.iter().map(|e| e.rid()).collect();
    rids.sort_unstable();
    is_identity(rids.into_iter())
}
