//! The mid-build metadata-edit seam: [`MetadataEdit`] and [`MetadataTable`].
//!
//! After [`ModuleWriter`](super::ModuleWriter) assembles the table rows and
//! heaps but before they are serialized, a [`WriterHook`](super::WriterHook)
//! gets a `&mut MetadataEdit` to apply the heavier, irregular metadata tricks
//! the normal build path deliberately can't express.

use std::collections::HashMap;

use super::heaps::{BlobHeap, StringsHeap};
use super::Rows;

macro_rules! metadata_tables {
    ($($(#[$doc:meta])* $variant:ident => $field:ident = $bit:literal),* $(,)?) => {
        /// One of the metadata tables hao writes, used to target a table through
        /// the mid-build [`MetadataEdit`] seam (e.g. to duplicate its last row or
        /// override its advertised row count).
        ///
        /// This enum is `#[non_exhaustive]`: new tables may be added.
        #[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
        #[non_exhaustive]
        pub enum MetadataTable {
            $($(#[$doc])* $variant),*
        }

        impl MetadataTable {
            /// The table's bit position in the tables-stream `Valid` mask.
            pub(super) fn bit(self) -> u8 {
                match self { $(Self::$variant => $bit),* }
            }
        }

        impl Rows {
            pub(super) fn table_len(&self, table: MetadataTable) -> usize {
                match table { $(MetadataTable::$variant => self.$field.len()),* }
            }

            /// Clones the last row of `table` and appends the copy. Returns the
            /// new row count, or `None` when the table is empty.
            pub(super) fn duplicate_last(&mut self, table: MetadataTable) -> Option<usize> {
                match table {
                    $(MetadataTable::$variant => {
                        let row = self.$field.last()?.clone();
                        self.$field.push(row);
                        Some(self.$field.len())
                    })*
                }
            }

            /// Reverses the row order of `table` in place.
            pub(super) fn reverse(&mut self, table: MetadataTable) {
                match table { $(MetadataTable::$variant => self.$field.reverse()),* }
            }
        }
    };
}

metadata_tables! {
    /// Module: this module's name and MVID.
    Module => module = 0x00,
    /// TypeRef: references to types in other modules/assemblies.
    TypeRef => type_ref = 0x01,
    /// TypeDef: types defined in this module.
    TypeDef => type_def = 0x02,
    /// Field: fields defined in this module.
    Field => field = 0x04,
    /// MethodDef: methods defined in this module.
    Method => method = 0x06,
    /// Param: parameter names and flags.
    Param => param = 0x08,
    /// InterfaceImpl: interfaces each type implements.
    InterfaceImpl => interface_impl = 0x09,
    /// MemberRef: references to members of other types.
    MemberRef => member_ref = 0x0A,
    /// Constant: default values of fields, params and properties.
    Constant => constant = 0x0B,
    /// CustomAttribute: custom attributes.
    CustomAttribute => custom_attribute = 0x0C,
    /// FieldMarshal: native marshalling of fields and params.
    FieldMarshal => field_marshal = 0x0D,
    /// DeclSecurity: declarative security attributes.
    DeclSecurity => decl_security = 0x0E,
    /// ClassLayout: explicit packing and size of types.
    ClassLayout => class_layout = 0x0F,
    /// FieldLayout: explicit field offsets.
    FieldLayout => field_layout = 0x10,
    /// StandAloneSig: local variable and `calli` signatures.
    StandAloneSig => stand_alone_sig = 0x11,
    /// EventMap: which events each type owns.
    EventMap => event_map = 0x12,
    /// Event: events.
    Event => event = 0x14,
    /// PropertyMap: which properties each type owns.
    PropertyMap => property_map = 0x15,
    /// Property: properties.
    Property => property = 0x17,
    /// MethodSemantics: links accessors to events/properties.
    MethodSemantics => method_semantics = 0x18,
    /// MethodImpl: explicit method overrides.
    MethodImpl => method_impl = 0x19,
    /// ModuleRef: referenced modules.
    ModuleRef => module_ref = 0x1A,
    /// TypeSpec: constructed/instantiated type signatures.
    TypeSpec => type_spec = 0x1B,
    /// ImplMap: P/Invoke mappings.
    ImplMap => impl_map = 0x1C,
    /// FieldRVA: RVAs of mapped field data.
    FieldRVA => field_rva = 0x1D,
    /// Assembly: this assembly's identity.
    Assembly => assembly = 0x20,
    /// AssemblyRef: referenced assemblies.
    AssemblyRef => assembly_ref = 0x23,
    /// File: files in the assembly.
    File => file = 0x26,
    /// ExportedType: types forwarded/exported by this assembly.
    ExportedType => exported_type = 0x27,
    /// ManifestResource: embedded or linked resources.
    ManifestResource => manifest_resource = 0x28,
    /// NestedClass: nesting relationships.
    NestedClass => nested_class = 0x29,
    /// GenericParam: generic parameters.
    GenericParam => generic_param = 0x2A,
    /// MethodSpec: generic method instantiations.
    MethodSpec => method_spec = 0x2B,
    /// GenericParamConstraint: constraints on generic parameters.
    GenericParamConstraint => generic_param_constraint = 0x2C,
}

/// An advanced, low-level seam into the *assembled* metadata, handed to
/// [`WriterHook::on_metadata`](super::WriterHook::on_metadata) after hao builds
/// the table rows and heaps but before they are serialized to bytes.
///
/// It exposes exactly the levers the normal build path does **not** offer —
/// the heavier metadata tricks hao otherwise can't express: duplicating a row
/// in a table that is normally deduplicated, bypassing heap deduplication, and
/// advertising a row count that differs from the rows actually written. These
/// produce deliberately irregular (though often still loadable) metadata that
/// trips naive parsers; correctness is the caller's responsibility.
///
/// This is intentionally **not** a full raw-table-write API: you cannot
/// construct arbitrary new rows from scratch here (that would require exposing
/// every internal row and token type). Build normal metadata through the
/// [`Module`](crate::Module) model; reach for `MetadataEdit` only for the
/// irregular tricks.
///
/// # Example
///
/// ```
/// use hao::dotnet::{MetadataEdit, MetadataTable, WriterHook, WriterOptions};
/// use hao::prelude::{well_known::SystemType, *};
///
/// struct Decoy;
/// impl WriterHook for Decoy {
///     fn on_metadata(&mut self, md: &mut MetadataEdit) -> hao::error::Result<()> {
///         // Append an un-deduplicated blob (a real heap entry, but stored even
///         // if identical bytes already exist) and a decoy TypeRef row.
///         let _offset = md.add_blob_no_dedup(b"decoy");
///         md.duplicate_last_row(MetadataTable::TypeRef);
///         Ok(())
///     }
/// }
///
/// let mut module = Module::new("Demo", ModuleKind::Dll, TargetRuntime::NetCore(9));
/// let _ = module.corlib_type(SystemType::Object)?;
///
/// let mut hook = Decoy;
/// let bytes = module.write_with_options(WriterOptions::default().with_hook(&mut hook))?;
/// assert!(!bytes.is_empty());
/// # Ok::<(), hao::error::HaoError>(())
/// ```
pub struct MetadataEdit<'a> {
    pub(super) rows: &'a mut Rows,
    pub(super) strings: &'a mut StringsHeap,
    pub(super) blobs: &'a mut BlobHeap,
    pub(super) row_count_overrides: &'a mut HashMap<u8, u32>,
    /// Extra metadata streams to emit after the standard five, in push order.
    /// Each is serialized verbatim (padded to a 4-byte boundary like the rest).
    pub(super) extra_streams: &'a mut Vec<(String, Vec<u8>)>,
    /// The `SORTED` mask advertised in the tables-stream header. Starts as the
    /// canonical set of sort-dependent tables; clearing a table's bit while its
    /// rows are left unsorted is the "unsorted tables" trick.
    pub(super) sorted_mask: &'a mut u64,
}

impl MetadataEdit<'_> {
    /// The number of rows currently assembled for `table`.
    pub fn row_count(&self, table: MetadataTable) -> usize {
        self.rows.table_len(table)
    }

    /// Clones the last row of `table` and appends the copy, producing a
    /// duplicate row even in a table hao normally deduplicates. Returns `true`
    /// if a row was duplicated, or `false` when the table is empty.
    ///
    /// The advertised row count follows the real count unless you also call
    /// [`set_advertised_row_count`](Self::set_advertised_row_count).
    pub fn duplicate_last_row(&mut self, table: MetadataTable) -> bool {
        self.rows.duplicate_last(table).is_some()
    }

    /// Appends a length-prefixed blob to the `#Blob` heap **without** going
    /// through deduplication, so identical bytes already present are stored a
    /// second time. Returns the blob's heap offset.
    pub fn add_blob_no_dedup(&mut self, bytes: &[u8]) -> u32 {
        self.blobs.add_no_dedup(bytes)
    }

    /// Appends a NUL-terminated string to the `#Strings` heap **without**
    /// deduplication. Returns the string's heap offset.
    pub fn add_string_no_dedup(&mut self, value: &str) -> u32 {
        self.strings.add_no_dedup(value)
    }

    /// Appends raw bytes to the `#Blob` heap verbatim — no length prefix, no
    /// deduplication. Returns the offset the bytes start at. For injecting
    /// arbitrary padding or malformed entries; a well-formed blob needs its own
    /// compressed length prefix.
    pub fn push_raw_blob_bytes(&mut self, bytes: &[u8]) -> u32 {
        self.blobs.push_raw(bytes)
    }

    /// Appends raw bytes to the `#Strings` heap verbatim — no terminator, no
    /// deduplication. Returns the offset the bytes start at.
    pub fn push_raw_string_bytes(&mut self, bytes: &[u8]) -> u32 {
        self.strings.push_raw(bytes)
    }

    /// Overrides the row count advertised for `table` in the tables-stream
    /// header, independent of the rows actually written (an oversized or
    /// mismatched count). The written row bodies are unchanged, so a count
    /// larger than the real one makes naive readers over-read into the next
    /// table.
    ///
    /// This affects only the advertised count, not the index widths hao uses to
    /// encode the rows; crossing the 65535-row boundary therefore makes the
    /// header inconsistent with the body and the image will generally not load.
    pub fn set_advertised_row_count(&mut self, table: MetadataTable, count: u32) {
        self.row_count_overrides.insert(table.bit(), count);
    }

    /// Removes a previous [`set_advertised_row_count`](Self::set_advertised_row_count)
    /// override for `table`, restoring the real row count.
    pub fn clear_advertised_row_count(&mut self, table: MetadataTable) {
        self.row_count_overrides.remove(&table.bit());
    }

    /// Appends an extra metadata stream named `name` carrying `bytes`, emitted
    /// after the standard `#~`/`#Strings`/`#US`/`#GUID`/`#Blob` set. The CLR
    /// loader ignores streams whose name it does not recognize, so this is a
    /// cheap decoy that breaks tools assuming the fixed five-stream layout.
    /// `bytes` is written verbatim (padded to a 4-byte boundary, as every stream
    /// is); a well-formed heap stream must carry its own internal structure.
    pub fn append_stream(&mut self, name: &str, bytes: Vec<u8>) {
        self.extra_streams.push((name.to_owned(), bytes));
    }

    /// Appends a decoy stream named `#Str` holding a copy of the `#Strings`
    /// heap, so it passes for a real heap to shallow parsers while the loader
    /// ignores the unknown name. This is the stream the old `with_decoy_stream`
    /// flag emitted.
    pub fn append_decoy_stream(&mut self) {
        let decoy = self.strings.data.clone();
        self.extra_streams.push(("#Str".to_owned(), decoy));
    }

    /// Sets or clears `table`'s bit in the advertised `SORTED` mask of the
    /// tables-stream header, without touching the rows. Clearing the bit for a
    /// table whose rows are not in sorted order keeps the header honest; setting
    /// it for an unsorted table is the mismatch that trips naive parsers.
    pub fn set_sorted(&mut self, table: MetadataTable, sorted: bool) {
        let bit = 1u64 << table.bit();
        if sorted {
            *self.sorted_mask |= bit;
        } else {
            *self.sorted_mask &= !bit;
        }
    }

    /// Reverses `table`'s rows into a non-sorted order and clears its `SORTED`
    /// bit, the "unsorted tables" trick: runtime-legal (the CLR re-sorts on
    /// load) but it trips naive parsers that assume the standard ascending
    /// order.
    ///
    /// Note: the seam runs *after* hao sorts the tables, so the original
    /// insertion order is gone; this produces a reversed (hence non-sorted)
    /// permutation rather than the pre-sort order. The anti-parser intent —
    /// unsorted rows with `SORTED = 0` — is preserved either way.
    pub fn unsort_table(&mut self, table: MetadataTable) {
        self.rows.reverse(table);
        self.set_sorted(table, false);
    }
}
