//! Rebuilds the metadata of a [`Module`] and writes it into a copy of the
//! original PE image.
//!
//! New metadata, method bodies, field data and resources replace the content
//! after the COR20 header inside the existing code section. The import table
//! is rebuilt at the end of the section so the IAT stays valid.

mod build;
mod edit;
mod heaps;
mod hooks;
mod image;
mod metadata;
mod options;
mod pdb;
mod pe_layout;
mod preserve;
mod references;
#[cfg(feature = "signing")]
mod signing;
mod tables;
mod tokens;

pub use edit::{MetadataEdit, MetadataTable};
pub use hooks::{
    DecoyStreamHook, ShadowHeapHook, ShadowHeapKind, ShrinkDataDirectoriesHook, UnsortedTablesHook,
    DROP_CLR_HEADER_DIRECTORIES,
};
pub use options::{ImageBytesPhase, NoHook, WriterHook, WriterOptions};
#[cfg(feature = "signing")]
pub use signing::SnkKey;

pub use image::WriteOutput;
pub(crate) use image::{write_module_and_pdb, write_module_with_image};
use metadata::{pad4, serialize_metadata_root};

use std::collections::HashMap;

use heaps::*;

use crate::{
    dotnet::{entries::*, md::streams::tables_stream::*},
    error::{HaoError, Result},
    Module,
};

/// The canonical `SORTED` mask hao stamps into the tables-stream header: the
/// set of tables the runtime keeps sorted by their key.
const SORTED_TABLES_MASK: u64 = 0x0000_1600_3301_FA00;

struct Rids<T> {
    map: HashMap<usize, u32>,
    list: Vec<Entry<T>>,
}

impl<T> Default for Rids<T> {
    fn default() -> Self {
        Self {
            map: HashMap::new(),
            list: Vec::new(),
        }
    }
}

impl<T> Rids<T> {
    fn get(&self, entry: &Entry<T>) -> Option<u32> {
        self.map.get(&entry.key()).copied()
    }

    fn add(&mut self, entry: &Entry<T>) -> u32 {
        if let Some(rid) = self.get(entry) {
            return rid;
        }
        self.list.push(entry.clone());
        let rid = self.list.len() as u32;
        self.map.insert(entry.key(), rid);
        rid
    }

    /// Registers an entry owned through a list column (fields, methods,
    /// params, ...), whose owner's run counts it once per listing. Listing one
    /// entry twice would give it one row but shift every later run, so that
    /// is an error rather than a silent reuse.
    fn add_owned(&mut self, entry: &Entry<T>, table: &'static str) -> Result<u32> {
        if self.get(entry).is_some() {
            return Err(err(format!(
                "a {table} entry is listed more than once (in one owner or in several)"
            )));
        }
        Ok(self.add(entry))
    }
}

#[derive(Default)]
struct Rows {
    module: Vec<ModulesTableRow>,
    type_ref: Vec<TypeRefTableRow>,
    type_def: Vec<TypeDefTableRow>,
    field: Vec<FieldTableRow>,
    method: Vec<MethodTableRow>,
    param: Vec<ParamTableRow>,
    interface_impl: Vec<InterfaceImplTableRow>,
    member_ref: Vec<MemberRefTableRow>,
    constant: Vec<ConstantTableRow>,
    custom_attribute: Vec<CustomAttributeTableRow>,
    field_marshal: Vec<FieldMarshalTableRow>,
    decl_security: Vec<DeclSecurityTableRow>,
    class_layout: Vec<ClassLayoutTableRow>,
    field_layout: Vec<FieldLayoutTableRow>,
    stand_alone_sig: Vec<StandAloneSigTableRow>,
    event_map: Vec<EventMapTableRow>,
    event: Vec<EventTableRow>,
    property_map: Vec<PropertyMapTableRow>,
    property: Vec<PropertyTableRow>,
    method_semantics: Vec<MethodSemanticsTableRow>,
    method_impl: Vec<MethodImplTableRow>,
    module_ref: Vec<ModuleRefTableRow>,
    type_spec: Vec<TypeSpecTableRow>,
    impl_map: Vec<ImplMapTableRow>,
    field_rva: Vec<FieldRVATableRow>,
    assembly: Vec<AssemblyTableRow>,
    assembly_ref: Vec<AssemblyRefTableRow>,
    file: Vec<FileTableRow>,
    exported_type: Vec<ExportedTypeTableRow>,
    manifest_resource: Vec<ManifestResourceTableRow>,
    nested_class: Vec<NestedClassTableRow>,
    generic_param: Vec<GenericParamTableRow>,
    method_spec: Vec<MethodSpecTableRow>,
    generic_param_constraint: Vec<GenericParamConstraintTableRow>,
}

pub(super) struct ModuleWriter<'m> {
    module: &'m Module,
    strings: StringsHeap,
    blobs: BlobHeap,
    guids: GuidHeap,
    user_strings: UserStringHeap,

    type_defs: Rids<TypeDef>,
    fields: Rids<Field>,
    methods: Rids<Method>,
    params: Rids<Param>,
    properties: Rids<Property>,
    events: Rids<Event>,
    generic_params: Rids<GenericParam>,
    type_refs: Rids<TypeRef>,
    type_specs: Rids<TypeSpec>,
    member_refs: Rids<MemberRef>,
    method_specs: Rids<MethodSpec>,
    module_refs: Rids<ModuleRef>,
    assembly_refs: Rids<AssemblyRef>,
    files: Rids<File>,
    exported_types: Rids<ExportedType>,
    stand_alone_sigs: HashMap<u32, u32>,

    rows: Rows,
    pub(super) code: Vec<u8>,
    pub(super) field_data: Vec<u8>,
    pub(super) resources: Vec<u8>,
    section_rva: u32,
    pending_field_rvas: Vec<(u32, Vec<u8>)>,

    /// Per-table advertised row-count overrides, keyed by the table's bit in the
    /// tables-stream `Valid` mask. Set via the mid-build [`MetadataEdit`] seam;
    /// empty by default, which reproduces hao's normal output exactly.
    row_count_overrides: HashMap<u8, u32>,
    /// Extra metadata streams appended after the standard five, pushed through
    /// the [`MetadataEdit`] seam. Empty by default.
    extra_streams: Vec<(String, Vec<u8>)>,
    /// Decoy streams emitted *before* the standard heaps (right after `#~`),
    /// pushed through the [`MetadataEdit`] seam. A duplicate heap name placed
    /// here shadows the genuine one for a first-wins parser while the runtime,
    /// which binds the last header of a name, still uses the real heap. Empty by
    /// default.
    leading_streams: Vec<(String, Vec<u8>)>,
    /// The `SORTED` mask advertised in the tables-stream header. Initialized to
    /// the canonical set; the [`MetadataEdit`] seam can clear table bits.
    sorted_mask: u64,

    /// Emit every table in original-RID order so tokens survive the round-trip
    /// (see [`preserve`]). Only ever set when [`preserve::preservable`] held, so
    /// the RID-ordered walk reproduces a dense `1..=N` per table.
    preserve_rids: bool,
}

pub(super) fn err(msg: impl Into<String>) -> HaoError {
    HaoError::WriteError(msg.into())
}

impl<'m> ModuleWriter<'m> {
    pub(super) fn new(module: &'m Module, section_rva: u32, preserve_rids: bool) -> Self {
        Self {
            module,
            strings: Default::default(),
            blobs: Default::default(),
            guids: Default::default(),
            user_strings: Default::default(),
            type_defs: Default::default(),
            fields: Default::default(),
            methods: Default::default(),
            params: Default::default(),
            properties: Default::default(),
            events: Default::default(),
            generic_params: Default::default(),
            type_refs: Default::default(),
            type_specs: Default::default(),
            member_refs: Default::default(),
            method_specs: Default::default(),
            module_refs: Default::default(),
            assembly_refs: Default::default(),
            files: Default::default(),
            exported_types: Default::default(),
            stand_alone_sigs: HashMap::new(),
            rows: Default::default(),
            code: Vec::new(),
            field_data: Vec::new(),
            resources: Vec::new(),
            section_rva,
            pending_field_rvas: Vec::new(),
            row_count_overrides: HashMap::new(),
            extra_streams: Vec::new(),
            leading_streams: Vec::new(),
            sorted_mask: SORTED_TABLES_MASK,
            preserve_rids,
        }
    }
}
