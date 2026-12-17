//! The mid-build metadata-edit seam: [`MetadataEdit`] and [`MetadataTable`].
//!
//! After [`ModuleWriter`](super::ModuleWriter) assembles the table rows and
//! heaps but before they are serialized, a [`WriterHook`](super::WriterHook)
//! gets a `&mut MetadataEdit` to apply the heavier, irregular metadata tricks
//! the normal build path deliberately can't express.

use std::collections::HashMap;

use super::heaps::{BlobHeap, GuidHeap, StringsHeap};
use super::tables::{ValidateCx, ValidateRow};
use super::{err, Rows};
use crate::dotnet::md::streams::tables_stream::*;
use crate::error::Result;

macro_rules! metadata_tables {
    ($(
        $(#[$doc:meta])*
        $variant:ident => $field:ident : $row:ty [ $rows_fn:ident, $rows_mut_fn:ident ] = $bit:literal
    ),* $(,)?) => {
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

            /// Runs every row of every table through its per-column structural
            /// checks (see [`MetadataEdit::validate`]).
            fn validate_columns(&self, cx: &ValidateCx) -> Result<()> {
                $(
                    for row in &self.$field {
                        row.validate_row(cx)?;
                    }
                )*
                Ok(())
            }
        }

        impl MetadataEdit<'_> {
            $(
                #[doc = concat!(
                    "The assembled `", stringify!($variant),
                    "` table rows, read-only."
                )]
                pub fn $rows_fn(&self) -> &[$row] {
                    &self.rows.$field
                }

                #[doc = concat!(
                    "The assembled `", stringify!($variant),
                    "` table rows as a mutable `Vec`, for arbitrary push/pop/edit."
                )]
                ///
                /// This is the raw row store: edits are written verbatim with no
                /// re-validation or fix-up. Heap offsets and coded tokens you
                /// write must be valid, and if you add or reorder rows in a
                /// sorted table either restore its order with
                /// [`sort_table`](Self::sort_table) or clear its sort bit with
                /// [`set_sorted(table, false)`](Self::set_sorted). Call
                /// [`validate`](Self::validate) to catch accidental corruption.
                pub fn $rows_mut_fn(&mut self) -> &mut Vec<$row> {
                    &mut self.rows.$field
                }
            )*
        }
    };
}

metadata_tables! {
    /// Module: this module's name and MVID.
    Module => module: ModulesTableRow [module_rows, module_rows_mut] = 0x00,
    /// TypeRef: references to types in other modules/assemblies.
    TypeRef => type_ref: TypeRefTableRow [type_ref_rows, type_ref_rows_mut] = 0x01,
    /// TypeDef: types defined in this module.
    TypeDef => type_def: TypeDefTableRow [type_def_rows, type_def_rows_mut] = 0x02,
    /// Field: fields defined in this module.
    Field => field: FieldTableRow [field_rows, field_rows_mut] = 0x04,
    /// MethodDef: methods defined in this module.
    Method => method: MethodTableRow [method_rows, method_rows_mut] = 0x06,
    /// Param: parameter names and flags.
    Param => param: ParamTableRow [param_rows, param_rows_mut] = 0x08,
    /// InterfaceImpl: interfaces each type implements.
    InterfaceImpl => interface_impl: InterfaceImplTableRow [interface_impl_rows, interface_impl_rows_mut] = 0x09,
    /// MemberRef: references to members of other types.
    MemberRef => member_ref: MemberRefTableRow [member_ref_rows, member_ref_rows_mut] = 0x0A,
    /// Constant: default values of fields, params and properties.
    Constant => constant: ConstantTableRow [constant_rows, constant_rows_mut] = 0x0B,
    /// CustomAttribute: custom attributes.
    CustomAttribute => custom_attribute: CustomAttributeTableRow [custom_attribute_rows, custom_attribute_rows_mut] = 0x0C,
    /// FieldMarshal: native marshalling of fields and params.
    FieldMarshal => field_marshal: FieldMarshalTableRow [field_marshal_rows, field_marshal_rows_mut] = 0x0D,
    /// DeclSecurity: declarative security attributes.
    DeclSecurity => decl_security: DeclSecurityTableRow [decl_security_rows, decl_security_rows_mut] = 0x0E,
    /// ClassLayout: explicit packing and size of types.
    ClassLayout => class_layout: ClassLayoutTableRow [class_layout_rows, class_layout_rows_mut] = 0x0F,
    /// FieldLayout: explicit field offsets.
    FieldLayout => field_layout: FieldLayoutTableRow [field_layout_rows, field_layout_rows_mut] = 0x10,
    /// StandAloneSig: local variable and `calli` signatures.
    StandAloneSig => stand_alone_sig: StandAloneSigTableRow [stand_alone_sig_rows, stand_alone_sig_rows_mut] = 0x11,
    /// EventMap: which events each type owns.
    EventMap => event_map: EventMapTableRow [event_map_rows, event_map_rows_mut] = 0x12,
    /// Event: events.
    Event => event: EventTableRow [event_rows, event_rows_mut] = 0x14,
    /// PropertyMap: which properties each type owns.
    PropertyMap => property_map: PropertyMapTableRow [property_map_rows, property_map_rows_mut] = 0x15,
    /// Property: properties.
    Property => property: PropertyTableRow [property_rows, property_rows_mut] = 0x17,
    /// MethodSemantics: links accessors to events/properties.
    MethodSemantics => method_semantics: MethodSemanticsTableRow [method_semantics_rows, method_semantics_rows_mut] = 0x18,
    /// MethodImpl: explicit method overrides.
    MethodImpl => method_impl: MethodImplTableRow [method_impl_rows, method_impl_rows_mut] = 0x19,
    /// ModuleRef: referenced modules.
    ModuleRef => module_ref: ModuleRefTableRow [module_ref_rows, module_ref_rows_mut] = 0x1A,
    /// TypeSpec: constructed/instantiated type signatures.
    TypeSpec => type_spec: TypeSpecTableRow [type_spec_rows, type_spec_rows_mut] = 0x1B,
    /// ImplMap: P/Invoke mappings.
    ImplMap => impl_map: ImplMapTableRow [impl_map_rows, impl_map_rows_mut] = 0x1C,
    /// FieldRVA: RVAs of mapped field data.
    FieldRVA => field_rva: FieldRVATableRow [field_rva_rows, field_rva_rows_mut] = 0x1D,
    /// Assembly: this assembly's identity.
    Assembly => assembly: AssemblyTableRow [assembly_rows, assembly_rows_mut] = 0x20,
    /// AssemblyRef: referenced assemblies.
    AssemblyRef => assembly_ref: AssemblyRefTableRow [assembly_ref_rows, assembly_ref_rows_mut] = 0x23,
    /// File: files in the assembly.
    File => file: FileTableRow [file_rows, file_rows_mut] = 0x26,
    /// ExportedType: types forwarded/exported by this assembly.
    ExportedType => exported_type: ExportedTypeTableRow [exported_type_rows, exported_type_rows_mut] = 0x27,
    /// ManifestResource: embedded or linked resources.
    ManifestResource => manifest_resource: ManifestResourceTableRow [manifest_resource_rows, manifest_resource_rows_mut] = 0x28,
    /// NestedClass: nesting relationships.
    NestedClass => nested_class: NestedClassTableRow [nested_class_rows, nested_class_rows_mut] = 0x29,
    /// GenericParam: generic parameters.
    GenericParam => generic_param: GenericParamTableRow [generic_param_rows, generic_param_rows_mut] = 0x2A,
    /// MethodSpec: generic method instantiations.
    MethodSpec => method_spec: MethodSpecTableRow [method_spec_rows, method_spec_rows_mut] = 0x2B,
    /// GenericParamConstraint: constraints on generic parameters.
    GenericParamConstraint => generic_param_constraint: GenericParamConstraintTableRow [generic_param_constraint_rows, generic_param_constraint_rows_mut] = 0x2C,
}

impl Rows {
    /// Stably sorts `table` into the canonical key order ECMA-335 requires for
    /// the runtime-sorted tables (the same keys the build path applies before
    /// the seam runs). Returns `true` if `table` is one of those key-sorted
    /// tables, or `false` (leaving it untouched) for every other table.
    pub(super) fn sort_table(&mut self, table: MetadataTable) -> bool {
        use MetadataTable::*;
        match table {
            InterfaceImpl => self
                .interface_impl
                .sort_by_key(|r| (r.class.0, r.interface.encode())),
            Constant => self.constant.sort_by_key(|r| r.parent.encode()),
            CustomAttribute => self.custom_attribute.sort_by_key(|r| r.parent.encode()),
            FieldMarshal => self.field_marshal.sort_by_key(|r| r.parent.encode()),
            DeclSecurity => self.decl_security.sort_by_key(|r| r.parent.encode()),
            ClassLayout => self.class_layout.sort_by_key(|r| r.parent.0),
            FieldLayout => self.field_layout.sort_by_key(|r| r.field.0),
            MethodSemantics => self
                .method_semantics
                .sort_by_key(|r| r.association.encode()),
            MethodImpl => self.method_impl.sort_by_key(|r| r.class.0),
            ImplMap => self.impl_map.sort_by_key(|r| r.member_forwarded.encode()),
            FieldRVA => self.field_rva.sort_by_key(|r| r.field.0),
            NestedClass => self.nested_class.sort_by_key(|r| r.nested_class.0),
            GenericParam => self
                .generic_param
                .sort_by_key(|r| (r.owner.encode(), r.number)),
            GenericParamConstraint => self.generic_param_constraint.sort_by_key(|r| r.owner.0),
            _ => return false,
        }
        true
    }

    /// Checks that the member run-lists stay monotonic non-decreasing across
    /// their owner tables: each owner's run (`field_list`/`method_list` on
    /// TypeDef, `property_list` on PropertyMap, `event_list` on EventMap) must
    /// start at or after the previous owner's.
    fn validate_runlists(&self) -> Result<()> {
        fn monotonic(owner: &str, column: &str, starts: impl Iterator<Item = u32>) -> Result<()> {
            let mut prev = 0u32;
            for (i, start) in starts.enumerate() {
                if start < prev {
                    return Err(err(format!(
                        "metadata validation: {owner} row {} {column} = {start} \
                         is below the previous owner's {prev} (run-lists must be \
                         monotonic non-decreasing)",
                        i + 1
                    )));
                }
                prev = start;
            }
            Ok(())
        }

        monotonic(
            "TypeDef",
            "field_list",
            self.type_def.iter().map(|r| r.field_list.0),
        )?;
        monotonic(
            "TypeDef",
            "method_list",
            self.type_def.iter().map(|r| r.method_list.0),
        )?;
        monotonic(
            "PropertyMap",
            "property_list",
            self.property_map.iter().map(|r| r.property_list.0),
        )?;
        monotonic(
            "EventMap",
            "event_list",
            self.event_map.iter().map(|r| r.event_list.0),
        )?;
        Ok(())
    }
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
/// It also exposes the assembled rows directly: every table has a
/// `<table>_rows()` reader and a `<table>_rows_mut()` accessor returning the
/// raw `&mut Vec<...TableRow>`, so a hook can edit a field, push a row, or pop
/// one. The row and column/token types are re-exported at [`crate::dotnet`]
/// (e.g. `use hao::dotnet::{TypeDefTableRow, StringsStreamOffset};`). Build
/// normal metadata through the [`Module`](crate::Module) model; reach for these
/// raw accessors only for edits the model can't express.
///
/// # Raw-edit caveats
///
/// The `*_rows_mut()` accessors write verbatim, with no re-validation or
/// fix-up. When you edit rows yourself:
///
/// - Heap offsets ([`StringsStreamOffset`], [`BlobStreamOffset`],
///   [`GuidStreamOffset`]) and coded tokens / table indexes must point at
///   something real — use [`add_string_no_dedup`](Self::add_string_no_dedup) /
///   [`add_blob_no_dedup`](Self::add_blob_no_dedup) to intern new heap data and
///   take the returned offset.
/// - If you add or reorder rows in a table the runtime keeps sorted, either
///   restore the canonical key order with [`sort_table`](Self::sort_table) (keeps
///   the `SORTED` bit honest) or clear the bit with
///   [`set_sorted(table, false)`](Self::set_sorted) (the runtime re-sorts on load).
/// - The member run-lists `TypeDef.field_list`/`method_list`,
///   `PropertyMap.property_list` and `EventMap.event_list` must stay monotonic
///   non-decreasing across their owner rows (each row's run starts where the
///   previous owner's ended).
///
/// [`validate`](Self::validate) catches the accidental corruption (dangling
/// offsets/tokens, broken run-lists) while deliberately permitting the
/// intentional tricks above.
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
    /// Read-only, for validating `#GUID` indexes: the seam doesn't edit guids.
    pub(super) guids: &'a GuidHeap,
    pub(super) row_count_overrides: &'a mut HashMap<u8, u32>,
    /// Extra metadata streams to emit after the standard five, in push order.
    /// Each is serialized verbatim (padded to a 4-byte boundary like the rest).
    pub(super) extra_streams: &'a mut Vec<(String, Vec<u8>)>,
    /// Decoy streams to emit *before* the standard heaps (right after `#~`), in
    /// push order. Serialized verbatim like `extra_streams`.
    pub(super) leading_streams: &'a mut Vec<(String, Vec<u8>)>,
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

    /// The raw bytes of the assembled `#Strings` heap (the NUL-separated string
    /// blob, starting with its leading empty entry). A `StringsStreamOffset`
    /// indexes into these bytes.
    pub fn strings_bytes(&self) -> &[u8] {
        &self.strings.data
    }

    /// The raw bytes of the assembled `#Blob` heap (length-prefixed blobs,
    /// starting with its leading empty entry). A `BlobStreamOffset` indexes into
    /// these bytes.
    pub fn blob_bytes(&self) -> &[u8] {
        &self.blobs.data
    }

    /// Reverses the row order of `table` in place, a general reordering
    /// primitive. The advertised `SORTED` mask is untouched: for the
    /// "unsorted tables" trick pair this with
    /// [`set_sorted(table, false)`](Self::set_sorted).
    ///
    /// The seam runs *after* hao sorts the tables, so this produces a reversed
    /// (hence non-sorted) permutation rather than the original insertion order.
    pub fn reverse_table(&mut self, table: MetadataTable) {
        self.rows.reverse(table);
    }

    /// Re-sorts `table` into the canonical ECMA-335 key order and advertises its
    /// `SORTED` bit — the honest counterpart to [`reverse_table`](Self::reverse_table).
    ///
    /// Use it after adding or reordering rows in a runtime-sorted table through
    /// the `*_rows_mut` accessors to restore an order even strict parsers accept,
    /// instead of clearing the bit with [`set_sorted`](Self::set_sorted). It is a
    /// no-op for the tables the runtime does not keep sorted (whose `SORTED` bit
    /// stays clear).
    pub fn sort_table(&mut self, table: MetadataTable) {
        if self.rows.sort_table(table) {
            self.set_sorted(table, true);
        }
    }

    /// Checks the assembled metadata for *accidental* corruption, returning the
    /// first problem found. It deliberately permits every intentional trick this
    /// seam exists for; it only catches edits that would make the image
    /// unloadable by mistake:
    ///
    /// - Every typed column is in range: `#Strings`/`#Blob` offsets fall inside
    ///   their heap, `#GUID` indexes inside the guid count, and table indexes /
    ///   coded tokens reference a row that exists (0 = null is always allowed).
    /// - The member run-lists (`TypeDef.field_list`/`method_list`,
    ///   `PropertyMap.property_list`, `EventMap.event_list`) stay monotonic
    ///   non-decreasing across their owners.
    ///
    /// It does **not** flag the intentional tricks: advertised row-count
    /// overrides, a `SORTED` mask that disagrees with the row order, duplicate
    /// rows, or extra/decoy streams.
    ///
    /// The writer runs this automatically after the hooks when any hook is
    /// registered; disable it with
    /// [`WriterOptions::allow_malformed_metadata`](super::WriterOptions::allow_malformed_metadata),
    /// or force it on a plain write with
    /// [`WriterOptions::with_validation`](super::WriterOptions::with_validation).
    pub fn validate(&self) -> Result<()> {
        let cx = ValidateCx {
            rows: self.rows,
            strings_len: self.strings.data.len() as u32,
            blob_len: self.blobs.data.len() as u32,
            guid_count: (self.guids.data.len() / 16) as u32,
        };
        self.rows.validate_columns(&cx)?;
        self.rows.validate_runlists()?;
        Ok(())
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

    /// Emits an extra metadata stream named `name` carrying `bytes` *before* the
    /// standard heaps (right after `#~`), rather than after them like
    /// [`append_stream`](Self::append_stream).
    ///
    /// For a duplicate heap name this is the shadowing placement: the decoy
    /// header precedes the genuine heap's header, so a parser that binds the
    /// *first* header of a name (e.g. dnlib) reads the decoy, while the CoreCLR
    /// runtime — which binds the *last* header of a name — still reads the real
    /// heap and runs. `bytes` is written verbatim (padded to a 4-byte boundary).
    pub fn prepend_stream(&mut self, name: &str, bytes: Vec<u8>) {
        self.leading_streams.push((name.to_owned(), bytes));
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
}
