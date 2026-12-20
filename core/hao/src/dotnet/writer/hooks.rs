//! Built-in [`WriterHook`] implementations for the cheap metadata tricks.
//!
//! These wrap the [`MetadataEdit`] primitives into ready-made, composable hooks
//! so callers get the tricks without writing their own hook. They are added to
//! a [`WriterOptions`](super::WriterOptions) through
//! [`with_unsorted_tables`](super::WriterOptions::with_unsorted_tables) /
//! [`with_decoy_stream`](super::WriterOptions::with_decoy_stream), or directly
//! via [`add_hook`](super::WriterOptions::add_hook).

use super::{MetadataEdit, MetadataTable, WriterHook};
use crate::error::{HaoError, Result};

/// The sort-dependent tables: the ones the runtime keeps ordered by their key
/// (the bits set in the canonical `SORTED` mask). Leaving these unsorted while
/// advertising `SORTED = 0` is the trick [`UnsortedTablesHook`] performs.
const SORT_DEPENDENT_TABLES: &[MetadataTable] = &[
    MetadataTable::InterfaceImpl,
    MetadataTable::Constant,
    MetadataTable::CustomAttribute,
    MetadataTable::FieldMarshal,
    MetadataTable::DeclSecurity,
    MetadataTable::ClassLayout,
    MetadataTable::FieldLayout,
    MetadataTable::MethodSemantics,
    MetadataTable::MethodImpl,
    MetadataTable::ImplMap,
    MetadataTable::FieldRVA,
    MetadataTable::NestedClass,
    MetadataTable::GenericParam,
    MetadataTable::GenericParamConstraint,
];

/// A [`WriterHook`] that leaves the sort-dependent metadata tables unsorted and
/// advertises `SORTED = 0`. Runtime-legal (the CLR re-sorts on load) but it
/// trips naive parsers that assume the standard ascending order.
///
/// The seam runs after hao has already sorted the tables, so each affected
/// table is *reversed* into a non-sorted order rather than restored to its
/// original insertion order; the anti-parser intent is identical. Columns that
/// index a reversed table (custom-attribute parents, generic-parameter
/// constraint owners) are renumbered so they still reach the same rows.
#[derive(Debug, Default, Clone, Copy)]
pub struct UnsortedTablesHook;

impl UnsortedTablesHook {
    /// Constructs the hook.
    pub fn new() -> Self {
        Self
    }
}

impl WriterHook for UnsortedTablesHook {
    fn on_metadata(&mut self, md: &mut MetadataEdit) -> Result<()> {
        for &table in SORT_DEPENDENT_TABLES {
            // Compose the primitives: reverse the rows into a non-sorted order
            // and clear the matching `SORTED` bit so the header stays honest.
            md.reverse_table(table);
            md.set_sorted(table, false);
        }
        Ok(())
    }
}

/// A [`WriterHook`] that appends an extra, unreferenced metadata stream named
/// `#Str` holding a copy of the `#Strings` heap — a cheap decoy the CLR ignores
/// that breaks tools assuming the fixed five-stream set.
#[derive(Debug, Default, Clone, Copy)]
pub struct DecoyStreamHook;

impl DecoyStreamHook {
    /// Constructs the hook.
    pub fn new() -> Self {
        Self
    }
}

impl WriterHook for DecoyStreamHook {
    fn on_metadata(&mut self, md: &mut MetadataEdit) -> Result<()> {
        // Compose the primitives: copy the `#Strings` heap into an extra stream
        // under an unknown name the CLR loader ignores.
        let decoy = md.strings_bytes().to_vec();
        md.append_stream("#Str", decoy);
        Ok(())
    }
}

/// Which heap a [`ShadowHeapHook`] shadows with a duplicate, same-named decoy
/// stream.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
#[repr(u8)]
pub enum ShadowHeapKind {
    /// Shadow the `#Strings` heap (type/member names). The strongest target: a
    /// last-wins parser resolves every name to a wrong-but-same-shaped string.
    #[default]
    Strings,
    /// Shadow the `#US` user-string heap (the targets of `ldstr`).
    UserStrings,
    /// Shadow the `#GUID` heap (the module/type GUIDs).
    Guid,
    /// Shadow the `#Blob` heap (signatures, constants, custom-attribute values).
    Blob,
}

impl ShadowHeapKind {
    /// The metadata stream name this heap is served under.
    pub fn stream_name(self) -> &'static str {
        match self {
            ShadowHeapKind::Strings => "#Strings",
            ShadowHeapKind::UserStrings => "#US",
            ShadowHeapKind::Guid => "#GUID",
            ShadowHeapKind::Blob => "#Blob",
        }
    }
}

/// A [`WriterHook`] that emits a second stream under a *real* heap name
/// (`#Strings`/`#US`/`#GUID`/`#Blob`) carrying perturbed decoy content, placed
/// *before* the genuine heap (right after `#~`).
///
/// The CoreCLR runtime binds each heap to the **last** stream of its name, so it
/// reads the genuine heap (emitted after the decoy) and the image loads and runs
/// unchanged — the same rule hao's own reader follows. A parser that instead
/// binds the *first* stream of a name (dnlib, and the tools built on it —
/// dnSpy, de4dot) reads the decoy and resolves every index into garbage.
///
/// Unlike [`DecoyStreamHook`] (an extra stream under an *unknown* name the
/// loader ignores), this shadows a name the parser expects, and the decoy
/// content is deliberately *wrong*: for `#Strings`/`#Blob` the real heap bytes
/// are copied and perturbed (NUL boundaries preserved for `#Strings`, so the
/// decoy keeps the same string layout but different characters); `#US`/`#GUID`
/// get a small synthetic heap, since the writer seam does not expose their
/// bytes.
#[derive(Debug, Default, Clone, Copy)]
pub struct ShadowHeapHook {
    heap: ShadowHeapKind,
}

impl ShadowHeapHook {
    /// A shadow of the `#Strings` heap (the default, strongest target).
    pub fn new() -> Self {
        Self::default()
    }

    /// A shadow of a specific heap.
    pub fn for_heap(heap: ShadowHeapKind) -> Self {
        Self { heap }
    }
}

/// Case-flips every non-NUL byte, leaving NUL (and space, which would flip to
/// NUL) in place. Keeping the NUL positions means a `#Strings` decoy has the
/// same string boundaries as the real heap but different characters, so a
/// last-wins parser resolves names to plausible-shaped garbage rather than
/// over-reading.
fn perturb(bytes: &[u8]) -> Vec<u8> {
    bytes
        .iter()
        .map(|&b| match b ^ 0x20 {
            0 => b,
            n => n,
        })
        .collect()
}

impl WriterHook for ShadowHeapHook {
    fn on_metadata(&mut self, md: &mut MetadataEdit) -> Result<()> {
        let decoy = match self.heap {
            // Copy the real heap and perturb it: the leading byte of each of
            // these heaps is the empty entry (`0`), which `perturb` leaves alone.
            ShadowHeapKind::Strings => perturb(md.strings_bytes()),
            ShadowHeapKind::Blob => perturb(md.blob_bytes()),
            // The seam exposes neither `#US` nor `#GUID` bytes; a small synthetic
            // heap is enough — the CLR never reads the decoy, and a last-wins
            // parser only needs a same-named stream to bind to.
            ShadowHeapKind::UserStrings => vec![0x00, 0x05, b'x', 0x00, b'y', 0x00, 0x00],
            ShadowHeapKind::Guid => vec![
                0xDE, 0xAD, 0xBE, 0xEF, 0xDE, 0xAD, 0xBE, 0xEF, 0xDE, 0xAD, 0xBE, 0xEF, 0xDE, 0xAD,
                0xBE, 0xEF,
            ],
        };
        md.prepend_stream(self.heap.stream_name(), decoy);
        Ok(())
    }
}

/// The number of PE data directories to advertise when dropping the CLR header
/// directory (index 14): entries 0..=13 stay visible, 14 (the CLI/COM
/// descriptor) and 15 (reserved) fall out of the count. The physical directory
/// bytes are left in place; only the advertised count shrinks.
pub const DROP_CLR_HEADER_DIRECTORIES: u32 = 14;

/// Finds the file offset of the optional header's `NumberOfRvaAndSizes` field,
/// parsing only the handful of header fields needed to locate it. Returns
/// `None` if the bytes aren't a PE whose optional header is long enough to hold
/// the field (and its 16 data directories).
fn number_of_rva_and_sizes_offset(bytes: &[u8]) -> Option<usize> {
    let read_u16 = |off: usize| -> Option<u16> {
        bytes
            .get(off..off + 2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
    };
    // DOS header: `e_lfanew` (the PE-signature file offset) lives at 0x3C.
    let e_lfanew = bytes
        .get(0x3C..0x40)
        .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize)?;
    if bytes.get(e_lfanew..e_lfanew + 4) != Some(b"PE\0\0".as_slice()) {
        return None;
    }
    // COFF header is 20 bytes; the optional header follows it.
    let optional = e_lfanew + 4 + 20;
    // `NumberOfRvaAndSizes` sits at a magic-dependent offset: 92 for PE32
    // (0x10B), 108 for PE32+ (0x20B) — the two layouts differ in the width of
    // `ImageBase` and the stack/heap size fields.
    let field = match read_u16(optional)? {
        0x10B => optional + 92,
        0x20B => optional + 108,
        _ => return None,
    };
    // The field, plus the 16 data directories it counts, must be present.
    (field + 4 + 16 * 8 <= bytes.len()).then_some(field)
}

/// A [`WriterHook`] that lowers the PE optional header's `NumberOfRvaAndSizes`
/// so the CLR-runtime-header data directory (index 14) is no longer counted,
/// while leaving the directory bytes physically in the file. This is the
/// header-shrinking trick [`PEImage::recover_clr_rt_header`] recovers from: a
/// parser that locates the metadata through data directory #14 can no longer
/// see it and must fall back to scanning for the `BSJB` metadata root.
///
/// [`PEImage::recover_clr_rt_header`]: crate::io::PEImage::recover_clr_rt_header
///
/// `SizeOfOptionalHeader` is deliberately left unchanged, so the section headers
/// (located at its end) stay in place and the image's geometry is otherwise
/// intact.
///
/// Runtime-legality depends on the loader and is not universal; hao-obf proves
/// it by executing the output on the runtimes it targets before shipping it as a
/// protection.
#[derive(Debug, Clone, Copy)]
pub struct ShrinkDataDirectoriesHook {
    directories: u32,
}

impl Default for ShrinkDataDirectoriesHook {
    fn default() -> Self {
        Self {
            directories: DROP_CLR_HEADER_DIRECTORIES,
        }
    }
}

impl ShrinkDataDirectoriesHook {
    /// A hook that advertises [`DROP_CLR_HEADER_DIRECTORIES`] (14) directories,
    /// dropping the CLR header directory.
    pub fn new() -> Self {
        Self::default()
    }

    /// A hook that advertises exactly `directories` data directories.
    pub fn with_count(directories: u32) -> Self {
        Self { directories }
    }
}

impl WriterHook for ShrinkDataDirectoriesHook {
    fn on_image_bytes(&mut self, bytes: &mut Vec<u8>) -> Result<()> {
        let field = number_of_rva_and_sizes_offset(bytes).ok_or(HaoError::BadImageFormat(
            "ShrinkDataDirectoriesHook: could not locate NumberOfRvaAndSizes in the PE header",
        ))?;
        bytes[field..field + 4].copy_from_slice(&self.directories.to_le_bytes());
        Ok(())
    }
}
