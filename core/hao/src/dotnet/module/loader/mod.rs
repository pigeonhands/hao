//! Builds the entry graph from the raw metadata tables.
//!
//! Every row is first allocated as a placeholder entry so rows can reference
//! each other in any order, then filled in, then linked to its owner.

use pewter::pe::sections::cor20::Cor20Flags;

use super::{Module, ModuleLoadOptions};

use crate::{
    dotnet::{
        entries::*,
        il::{BodyReader, BodyResolver, MemberToken, MethodBody},
        md::streams::{
            tables_stream::{coded_tokens::*, metadata::TableLocations, *},
            MetadataStreams,
        },
        metadata::Metadata,
        signature::{SignatureReader, StandAloneSig, TokenResolver, TypeSig},
    },
    error::{HaoError, Result},
    io::ReadData,
};

mod link;

/// Rejects a table whose declared row count exceeds the configured ceiling,
/// before any per-row storage is allocated. This is the hard stop that keeps a
/// malformed or hostile `#~` header from driving an out-of-memory abort; the
/// implicit "rows must fit the tables stream" bound (enforced when the stream
/// is parsed) still applies when `max_rows` is `None`.
fn check_row_count(location: TableLocation, max_rows: Option<u32>) -> Result<()> {
    match max_rows {
        Some(max) if location.rows.0 > max => Err(HaoError::BadImageFormat(
            "metadata table declares more rows than the reader limit allows",
        )),
        _ => Ok(()),
    }
}

#[derive(Default)]
pub(crate) struct Tables {
    pub module: Vec<Entry<ModuleDef>>,
    pub type_refs: Vec<Entry<TypeRef>>,
    pub type_defs: Vec<Entry<TypeDef>>,
    pub fields: Vec<Entry<Field>>,
    pub methods: Vec<Entry<Method>>,
    pub params: Vec<Entry<Param>>,
    pub member_refs: Vec<Entry<MemberRef>>,
    pub properties: Vec<Entry<Property>>,
    pub events: Vec<Entry<Event>>,
    pub module_refs: Vec<Entry<ModuleRef>>,
    pub type_specs: Vec<Entry<TypeSpec>>,
    pub assembly: Vec<Entry<Assembly>>,
    pub assembly_refs: Vec<Entry<AssemblyRef>>,
    pub files: Vec<Entry<File>>,
    pub exported_types: Vec<Entry<ExportedType>>,
    pub resources: Vec<Entry<ManifestResource>>,
    pub generic_params: Vec<Entry<GenericParam>>,
    pub method_specs: Vec<Entry<MethodSpec>>,
    pub stand_alone_sigs: Vec<BlobStreamOffset>,
    pub top_level_types: Vec<Entry<TypeDef>>,
    pub entry_point: Option<Entry<Method>>,
}

pub(crate) struct Loader<'a> {
    md: &'a Metadata<'a>,
    streams: &'a MetadataStreams<'a>,
    locations: &'a TableLocations,
    t: Tables,
    ptrs: PtrTables,
    options: ModuleLoadOptions,
}

/// Indirection tables only present in uncompressed (`#-`) metadata.
#[derive(Default)]
struct PtrTables {
    fields: Vec<u32>,
    methods: Vec<u32>,
    params: Vec<u32>,
    events: Vec<u32>,
    properties: Vec<u32>,
}

fn get<T>(table: &[Entry<T>], rid: u32, name: &'static str) -> Result<Entry<T>> {
    rid.checked_sub(1)
        .and_then(|i| table.get(i as usize))
        .cloned()
        .ok_or(HaoError::InvalidEntryReference(name, rid as usize))
}

fn get_opt<T>(table: &[Entry<T>], rid: u32, name: &'static str) -> Result<Option<Entry<T>>> {
    if rid == 0 {
        Ok(None)
    } else {
        get(table, rid, name).map(Some)
    }
}

/// Entries `[start, next_start)` for list columns like `TypeDef.FieldList`.
/// With a pointer table the list indexes the pointer table instead.
fn range<T>(
    table: &[Entry<T>],
    ptrs: &[u32],
    start: u32,
    end: Option<u32>,
) -> Result<Vec<Entry<T>>> {
    let len = if ptrs.is_empty() {
        table.len()
    } else {
        ptrs.len()
    };
    let start = (start.max(1) - 1) as usize;
    let end = end.map(|e| (e.max(1) - 1) as usize).unwrap_or(len).min(len);
    if start >= end {
        return Ok(Vec::new());
    }
    if ptrs.is_empty() {
        Ok(table[start..end].to_vec())
    } else {
        ptrs[start..end]
            .iter()
            .map(|rid| get(table, *rid, std::any::type_name::<T>()))
            .collect()
    }
}

impl<'a> Loader<'a> {
    pub fn new_with_options(md: &'a Metadata<'a>, options: ModuleLoadOptions) -> Result<Self> {
        let streams = &md.metadata_streams;
        let locations = &streams.tables_stream.header.table_locations;

        // Reject absurd row counts before allocating per-row storage, so a
        // corrupt or hostile `#~` header can't drive an out-of-memory abort.
        fn placeholders<T: Default>(
            location: TableLocation,
            max_rows: Option<u32>,
        ) -> Result<Vec<Entry<T>>> {
            check_row_count(location, max_rows)?;
            Ok((1..=location.rows.0).map(Entry::placeholder).collect())
        }

        let max = options.max_table_rows;
        let t = Tables {
            module: placeholders(locations.module, max)?,
            type_refs: placeholders(locations.type_ref, max)?,
            type_defs: placeholders(locations.type_def, max)?,
            fields: placeholders(locations.field, max)?,
            methods: placeholders(locations.method, max)?,
            params: placeholders(locations.param, max)?,
            member_refs: placeholders(locations.member_ref, max)?,
            properties: placeholders(locations.property, max)?,
            events: placeholders(locations.event, max)?,
            module_refs: placeholders(locations.module_ref, max)?,
            type_specs: placeholders(locations.type_spec, max)?,
            assembly: placeholders(locations.assembly, max)?,
            assembly_refs: placeholders(locations.assembly_ref, max)?,
            files: placeholders(locations.file, max)?,
            exported_types: placeholders(locations.exported_type, max)?,
            resources: placeholders(locations.manifest_resource, max)?,
            generic_params: placeholders(locations.generic_param, max)?,
            method_specs: placeholders(locations.method_spec, max)?,
            ..Default::default()
        };

        Ok(Self {
            md,
            streams,
            locations,
            t,
            ptrs: PtrTables::default(),
            options,
        })
    }

    pub fn load(mut self) -> Result<Tables> {
        let l = self.locations;
        self.ptrs = PtrTables {
            fields: self
                .rows::<FieldPtrTableRow>(l.field_ptr)?
                .iter()
                .map(|r| r.field.0)
                .collect(),
            methods: self
                .rows::<MethodPtrTableRow>(l.method_ptr)?
                .iter()
                .map(|r| r.method.0)
                .collect(),
            params: self
                .rows::<ParamPtrTableRow>(l.param_ptr)?
                .iter()
                .map(|r| r.param.0)
                .collect(),
            events: self
                .rows::<EventPtrTableRow>(l.event_ptr)?
                .iter()
                .map(|r| r.event.0)
                .collect(),
            properties: self
                .rows::<PropertyPtrTableRow>(l.property_ptr)?
                .iter()
                .map(|r| r.property.0)
                .collect(),
        };
        let method_rvas = self.fill()?;
        self.link()?;
        self.load_bodies(&method_rvas)?;
        self.t.entry_point = self.entry_point()?;
        Ok(self.t)
    }

    /// Builds a loader over a freshly re-parsed image whose tables are populated
    /// with an existing module's entries, keyed by their original row id, so a
    /// method body read through it resolves tokens back to that module's own
    /// shared entries (setting a body on a table entry sets it on the module).
    /// Only the tables the body reader resolves against are filled.
    pub(crate) fn for_body_reload(
        md: &'a Metadata<'a>,
        module: &Module,
        options: ModuleLoadOptions,
    ) -> Result<Self> {
        let streams = &md.metadata_streams;
        let locations = &streams.tables_stream.header.table_locations;

        // Place each entry at `rid - 1`, growing with placeholder gaps. A valid
        // module's rids are dense, so gaps only arise for malformed input and
        // are never the target of a real token.
        fn by_rid<T: Default>(entries: impl Iterator<Item = Entry<T>>) -> Vec<Entry<T>> {
            let mut v: Vec<Entry<T>> = Vec::new();
            for entry in entries {
                let i = entry.rid().saturating_sub(1) as usize;
                if i >= v.len() {
                    v.resize_with(i + 1, || Entry::placeholder(0));
                }
                v[i] = entry;
            }
            v
        }

        let mut type_defs = Vec::new();
        let mut methods = Vec::new();
        let mut fields = Vec::new();
        for ty in module.all_types() {
            let borrowed = ty.get();
            methods.extend(borrowed.methods.iter().cloned());
            fields.extend(borrowed.fields.iter().cloned());
            drop(borrowed);
            type_defs.push(ty);
        }

        let sig_rows: Vec<StandAloneSigTableRow> = streams
            .tables_stream
            .row_iter(locations.stand_alone_sig)?
            .collect::<Result<_>>()?;

        let t = Tables {
            type_refs: by_rid(module.type_refs.iter().cloned()),
            type_specs: by_rid(module.type_specs.iter().cloned()),
            member_refs: by_rid(module.member_refs.iter().cloned()),
            method_specs: by_rid(module.method_specs.iter().cloned()),
            type_defs: by_rid(type_defs.into_iter()),
            methods: by_rid(methods.into_iter()),
            fields: by_rid(fields.into_iter()),
            stand_alone_sigs: sig_rows.into_iter().map(|r| r.signature).collect(),
            ..Tables::default()
        };

        Ok(Loader {
            md,
            streams,
            locations,
            t,
            ptrs: PtrTables::default(),
            options,
        })
    }

    /// Method-body RVAs indexed by logical MethodDef rid (`vec[rid - 1]`),
    /// following the MethodPtr indirection of uncompressed metadata.
    fn method_rvas_by_rid(&self) -> Result<Vec<u32>> {
        let l = self.locations;
        let rows: Vec<MethodTableRow> = self.rows(l.method)?;
        let ptr: Vec<MethodPtrTableRow> = self.rows(l.method_ptr)?;
        let count = if ptr.is_empty() {
            rows.len()
        } else {
            ptr.len()
        };
        let mut rvas = vec![0u32; count];
        if ptr.is_empty() {
            for (i, row) in rows.iter().enumerate() {
                rvas[i] = row.rva;
            }
        } else {
            for (logical, slot) in ptr.iter().zip(rvas.iter_mut()) {
                if let Some(row) = (logical.method.0 as usize)
                    .checked_sub(1)
                    .and_then(|i| rows.get(i))
                {
                    *slot = row.rva;
                }
            }
        }
        Ok(rvas)
    }

    fn is_il_body(method: &Entry<Method>) -> bool {
        let m = method.get();
        m.impl_flags & MethodImplFlags::CodeTypeMask == MethodImplFlags::IL
            && !m.flags.contains(MethodFlags::Abstract)
    }

    /// Reads the method body at `rva`, resolving tokens against this loader's
    /// (module-backed) tables.
    pub(crate) fn read_body_at(&self, rva: u32) -> Result<MethodBody> {
        let data = self.md.pe_image.create_reader(rva, None)?.remaining_slice();
        BodyReader::new(data, self).read()
    }

    fn rva_for(&self, rvas: &[u32], method: &Entry<Method>) -> u32 {
        method
            .rid()
            .checked_sub(1)
            .and_then(|i| rvas.get(i as usize))
            .copied()
            .unwrap_or(0)
    }

    /// Re-reads one method's body, overwriting the current one. Returns whether
    /// a body was set (false for abstract/extern methods, or a 0 RVA).
    pub(crate) fn reload_one(&self, method: &Entry<Method>) -> Result<bool> {
        let rvas = self.method_rvas_by_rid()?;
        let rva = self.rva_for(&rvas, method);
        if rva == 0 || !Self::is_il_body(method) {
            return Ok(false);
        }
        let body = self.read_body_at(rva)?;
        method.get_mut().body = Some(body);
        Ok(true)
    }

    /// Fills every IL method body that is currently `None`, returning the count.
    pub(crate) fn reload_missing(&self) -> Result<usize> {
        let rvas = self.method_rvas_by_rid()?;
        let mut count = 0;
        for method in &self.t.methods {
            if method.get().body.is_some() || !Self::is_il_body(method) {
                continue;
            }
            let rva = self.rva_for(&rvas, method);
            if rva == 0 {
                continue;
            }
            method.get_mut().body = Some(self.read_body_at(rva)?);
            count += 1;
        }
        Ok(count)
    }

    fn rows<T>(&self, location: TableLocation) -> Result<Vec<T>>
    where
        TablesStreamReader<'a>: ReadData<T>,
    {
        check_row_count(location, self.options.max_table_rows)?;
        self.streams.tables_stream.row_iter(location)?.collect()
    }

    fn string(&self, offset: StringsStreamOffset) -> Result<String> {
        self.streams
            .strings_stream
            .read_string(offset.0)
            .map(String::from)
    }

    fn blob(&self, offset: BlobStreamOffset) -> Result<&'a [u8]> {
        self.streams.blob_stream.read_blob(offset.0)
    }

    fn signature(&self, offset: BlobStreamOffset) -> Result<SignatureReader<'_, Self>> {
        Ok(SignatureReader::new(self.blob(offset)?, self))
    }

    fn guid(&self, offset: GuidStreamOffset) -> Result<uuid::Uuid> {
        self.streams.guid_stream.read_guid(offset.0)
    }

    fn type_def_or_ref(
        &self,
        token: CodedToken<TypeDefOrRefToken>,
    ) -> Result<Option<TypeDefOrRef>> {
        let t = &self.t;
        Ok(match token.target {
            TypeDefOrRefToken::TypeDef => {
                get_opt(&t.type_defs, token.rid, "TypeDef")?.map(TypeDefOrRef::TypeDef)
            }
            TypeDefOrRefToken::TypeRef => {
                get_opt(&t.type_refs, token.rid, "TypeRef")?.map(TypeDefOrRef::TypeRef)
            }
            TypeDefOrRefToken::TypeSpec => {
                get_opt(&t.type_specs, token.rid, "TypeSpec")?.map(TypeDefOrRef::TypeSpec)
            }
        })
    }

    fn method_def_or_ref(&self, token: CodedToken<MethodDefOrRefToken>) -> Result<MethodDefOrRef> {
        Ok(match token.target {
            MethodDefOrRefToken::Method => {
                MethodDefOrRef::Method(get(&self.t.methods, token.rid, "Method")?)
            }
            MethodDefOrRefToken::MemberRef => {
                MethodDefOrRef::MemberRef(get(&self.t.member_refs, token.rid, "MemberRef")?)
            }
        })
    }

    fn implementation(
        &self,
        token: CodedToken<ImplementationToken>,
    ) -> Result<Option<Implementation>> {
        let t = &self.t;
        Ok(match token.target {
            ImplementationToken::File => {
                get_opt(&t.files, token.rid, "File")?.map(Implementation::File)
            }
            ImplementationToken::AssemblyRef => {
                get_opt(&t.assembly_refs, token.rid, "AssemblyRef")?
                    .map(Implementation::AssemblyRef)
            }
            ImplementationToken::ExportedType => {
                get_opt(&t.exported_types, token.rid, "ExportedType")?
                    .map(Implementation::ExportedType)
            }
        })
    }

    /// Fills every placeholder entry from its table row, in dependency order,
    /// returning the method-body RVAs (aligned with `self.t.methods`). Each
    /// table is a focused `load_*` step.
    fn fill(&mut self) -> Result<Vec<u32>> {
        self.load_modules()?;
        self.load_type_refs()?;
        self.load_type_defs()?;
        self.load_fields()?;
        let method_rvas = self.load_methods()?;
        self.load_params()?;
        self.load_module_refs()?;
        self.load_type_specs()?;
        self.load_member_refs()?;
        self.load_properties()?;
        self.load_events()?;
        self.load_assembly()?;
        self.load_assembly_refs()?;
        self.load_files()?;
        self.load_exported_types()?;
        self.load_resources()?;
        self.load_generic_params()?;
        self.load_method_specs()?;
        self.load_stand_alone_sigs()?;
        self.load_property_map()?;
        self.load_event_map()?;
        Ok(method_rvas)
    }

    fn load_modules(&mut self) -> Result<()> {
        let l = self.locations;
        for (entry, row) in self
            .t
            .module
            .iter()
            .zip(self.rows::<ModulesTableRow>(l.module)?)
        {
            entry.replace(ModuleDef {
                generation: row.generation,
                name: self.string(row.name)?,
                mvid: self.guid(row.mvid)?,
                enc_id: self.guid(row.enc_id)?,
                enc_base_id: self.guid(row.enc_base_id)?,
                custom_attributes: Vec::new(),
            });
        }
        Ok(())
    }

    fn load_type_refs(&mut self) -> Result<()> {
        let l = self.locations;
        for (entry, row) in self
            .t
            .type_refs
            .iter()
            .zip(self.rows::<TypeRefTableRow>(l.type_ref)?)
        {
            let rid = row.resolution_scope.rid;
            let t = &self.t;
            let scope = match row.resolution_scope.target {
                ResolutionScopeToken::Module => {
                    get_opt(&t.module, rid, "Module")?.map(ResolutionScope::Module)
                }
                ResolutionScopeToken::ModuleRef => {
                    get_opt(&t.module_refs, rid, "ModuleRef")?.map(ResolutionScope::ModuleRef)
                }
                ResolutionScopeToken::AssemblyRef => {
                    get_opt(&t.assembly_refs, rid, "AssemblyRef")?.map(ResolutionScope::AssemblyRef)
                }
                ResolutionScopeToken::TypeRef => {
                    get_opt(&t.type_refs, rid, "TypeRef")?.map(ResolutionScope::TypeRef)
                }
            };
            entry.replace(TypeRef {
                scope,
                name: self.string(row.name)?,
                namespace: self.string(row.namespace)?,
                custom_attributes: Vec::new(),
            });
        }
        Ok(())
    }

    fn load_type_defs(&mut self) -> Result<()> {
        let l = self.locations;
        let type_rows = self.rows::<TypeDefTableRow>(l.type_def)?;
        for (i, row) in type_rows.iter().enumerate() {
            let next = type_rows.get(i + 1);
            self.t.type_defs[i].replace(TypeDef {
                flags: row.flags,
                name: self.string(row.name)?,
                namespace: self.string(row.namespace)?,
                extends: self.type_def_or_ref(row.extends)?,
                fields: range(
                    &self.t.fields,
                    &self.ptrs.fields,
                    row.field_list.0,
                    next.map(|n| n.field_list.0),
                )?,
                methods: range(
                    &self.t.methods,
                    &self.ptrs.methods,
                    row.method_list.0,
                    next.map(|n| n.method_list.0),
                )?,
                ..Default::default()
            });
        }
        Ok(())
    }

    fn load_fields(&mut self) -> Result<()> {
        let l = self.locations;
        for (entry, row) in self
            .t
            .fields
            .iter()
            .zip(self.rows::<FieldTableRow>(l.field)?)
        {
            entry.replace(Field {
                flags: row.flags,
                name: self.string(row.name)?,
                signature: self.signature(row.signature)?.read_field_sig()?,
                ..Default::default()
            });
        }
        Ok(())
    }

    /// Fills the method entries and returns their body RVAs, aligned with
    /// `self.t.methods`.
    fn load_methods(&mut self) -> Result<Vec<u32>> {
        let l = self.locations;
        let method_rows = self.rows::<MethodTableRow>(l.method)?;
        for (i, row) in method_rows.iter().enumerate() {
            let next = method_rows.get(i + 1);
            self.t.methods[i].replace(Method {
                flags: row.flags,
                impl_flags: row.impl_flags,
                name: self.string(row.name)?,
                signature: self.signature(row.signature)?.read_method_sig()?,
                params: range(
                    &self.t.params,
                    &self.ptrs.params,
                    row.param_list.0,
                    next.map(|n| n.param_list.0),
                )?,
                ..Default::default()
            });
        }
        Ok(method_rows.iter().map(|r| r.rva).collect())
    }

    fn load_params(&mut self) -> Result<()> {
        let l = self.locations;
        for (entry, row) in self
            .t
            .params
            .iter()
            .zip(self.rows::<ParamTableRow>(l.param)?)
        {
            entry.replace(Param {
                flags: row.flags,
                sequence: row.sequence,
                name: self.string(row.name)?,
                ..Default::default()
            });
        }
        Ok(())
    }

    fn load_module_refs(&mut self) -> Result<()> {
        let l = self.locations;
        for (entry, row) in self
            .t
            .module_refs
            .iter()
            .zip(self.rows::<ModuleRefTableRow>(l.module_ref)?)
        {
            entry.replace(ModuleRef {
                name: self.string(row.name)?,
                custom_attributes: Vec::new(),
            });
        }
        Ok(())
    }

    fn load_type_specs(&mut self) -> Result<()> {
        let l = self.locations;
        for (entry, row) in self
            .t
            .type_specs
            .iter()
            .zip(self.rows::<TypeSpecTableRow>(l.type_spec)?)
        {
            entry.replace(TypeSpec {
                signature: self
                    .signature(BlobStreamOffset(row.signature.0))?
                    .read_type()?,
                custom_attributes: Vec::new(),
            });
        }
        Ok(())
    }

    fn load_member_refs(&mut self) -> Result<()> {
        let l = self.locations;
        for (entry, row) in self
            .t
            .member_refs
            .iter()
            .zip(self.rows::<MemberRefTableRow>(l.member_ref)?)
        {
            let rid = row.class.rid;
            let t = &self.t;
            let parent = match row.class.target {
                MemberRefParentToken::TypeDef => {
                    MemberRefParent::TypeDef(get(&t.type_defs, rid, "TypeDef")?)
                }
                MemberRefParentToken::TypeRef => {
                    MemberRefParent::TypeRef(get(&t.type_refs, rid, "TypeRef")?)
                }
                MemberRefParentToken::ModuleRef => {
                    MemberRefParent::ModuleRef(get(&t.module_refs, rid, "ModuleRef")?)
                }
                MemberRefParentToken::Method => {
                    MemberRefParent::Method(get(&t.methods, rid, "Method")?)
                }
                MemberRefParentToken::TypeSpec => {
                    MemberRefParent::TypeSpec(get(&t.type_specs, rid, "TypeSpec")?)
                }
            };
            entry.replace(MemberRef {
                parent,
                name: self.string(row.name)?,
                signature: self.signature(row.signature)?.read_member_ref_sig()?,
                custom_attributes: Vec::new(),
            });
        }
        Ok(())
    }

    fn load_properties(&mut self) -> Result<()> {
        let l = self.locations;
        for (entry, row) in self
            .t
            .properties
            .iter()
            .zip(self.rows::<PropertyTableRow>(l.property)?)
        {
            entry.replace(Property {
                flags: row.prop_flags,
                name: self.string(row.name)?,
                signature: self.signature(row.ty)?.read_property_sig()?,
                ..Default::default()
            });
        }
        Ok(())
    }

    fn load_events(&mut self) -> Result<()> {
        let l = self.locations;
        for (entry, row) in self
            .t
            .events
            .iter()
            .zip(self.rows::<EventTableRow>(l.event)?)
        {
            entry.replace(Event {
                flags: row.event_flags,
                name: self.string(row.name)?,
                event_type: self.type_def_or_ref(row.event_type)?,
                ..Default::default()
            });
        }
        Ok(())
    }

    fn load_assembly(&mut self) -> Result<()> {
        let l = self.locations;
        for (entry, row) in self
            .t
            .assembly
            .iter()
            .zip(self.rows::<AssemblyTableRow>(l.assembly)?)
        {
            entry.replace(Assembly {
                hash_alg_id: row.hash_alg_id,
                version: Version {
                    major: row.major_version,
                    minor: row.minor_version,
                    build: row.build_number,
                    revision: row.revision_number,
                },
                flags: row.flags,
                public_key: self.blob(row.public_key)?.to_vec(),
                name: self.string(row.name)?,
                culture: self.string(row.locale)?,
                ..Default::default()
            });
        }
        Ok(())
    }

    fn load_assembly_refs(&mut self) -> Result<()> {
        let l = self.locations;
        for (entry, row) in self
            .t
            .assembly_refs
            .iter()
            .zip(self.rows::<AssemblyRefTableRow>(l.assembly_ref)?)
        {
            entry.replace(AssemblyRef {
                version: Version {
                    major: row.major_version,
                    minor: row.minor_version,
                    build: row.build_number,
                    revision: row.revision_number,
                },
                flags: row.flags,
                public_key_or_token: self.blob(row.public_key_or_token)?.to_vec(),
                name: self.string(row.name)?,
                culture: self.string(row.locale)?,
                hash_value: self.blob(row.hash_value)?.to_vec(),
                ..Default::default()
            });
        }
        Ok(())
    }

    fn load_files(&mut self) -> Result<()> {
        let l = self.locations;
        for (entry, row) in self.t.files.iter().zip(self.rows::<FileTableRow>(l.file)?) {
            entry.replace(File {
                flags: row.flags,
                name: self.string(row.name)?,
                hash_value: self.blob(row.hash_value)?.to_vec(),
                custom_attributes: Vec::new(),
            });
        }
        Ok(())
    }

    fn load_exported_types(&mut self) -> Result<()> {
        let l = self.locations;
        for (entry, row) in self
            .t
            .exported_types
            .iter()
            .zip(self.rows::<ExportedTypeTableRow>(l.exported_type)?)
        {
            entry.replace(ExportedType {
                flags: row.flags,
                type_def_id: row.type_def_id,
                name: self.string(row.type_name)?,
                namespace: self.string(row.type_namespace)?,
                implementation: self.implementation(row.implementation)?,
                custom_attributes: Vec::new(),
            });
        }
        Ok(())
    }

    fn load_resources(&mut self) -> Result<()> {
        let l = self.locations;
        for (entry, row) in self
            .t
            .resources
            .iter()
            .zip(self.rows::<ManifestResourceTableRow>(l.manifest_resource)?)
        {
            let data = match self.implementation(row.implementation)? {
                Some(implementation) => ResourceData::Linked {
                    implementation,
                    offset: row.offset,
                },
                None => ResourceData::Embedded(self.embedded_resource(row.offset)?),
            };
            entry.replace(ManifestResource {
                flags: row.flags,
                name: self.string(row.name)?,
                data,
                custom_attributes: Vec::new(),
            });
        }
        Ok(())
    }

    fn load_generic_params(&mut self) -> Result<()> {
        let l = self.locations;
        for (entry, row) in self
            .t
            .generic_params
            .iter()
            .zip(self.rows::<GenericParamTableRow>(l.generic_param)?)
        {
            entry.replace(GenericParam {
                number: row.number,
                flags: row.flags,
                name: self.string(row.name)?,
                ..Default::default()
            });
        }
        Ok(())
    }

    fn load_method_specs(&mut self) -> Result<()> {
        let l = self.locations;
        for (entry, row) in self
            .t
            .method_specs
            .iter()
            .zip(self.rows::<MethodSpecTableRow>(l.method_spec)?)
        {
            entry.replace(MethodSpec {
                method: self.method_def_or_ref(row.method)?,
                instantiation: self.signature(row.instantiation)?.read_method_spec_sig()?,
                custom_attributes: Vec::new(),
            });
        }
        Ok(())
    }

    fn load_stand_alone_sigs(&mut self) -> Result<()> {
        let l = self.locations;
        self.t.stand_alone_sigs = self
            .rows::<StandAloneSigTableRow>(l.stand_alone_sig)?
            .into_iter()
            .map(|r| r.signature)
            .collect();
        Ok(())
    }

    fn load_property_map(&mut self) -> Result<()> {
        let l = self.locations;
        let map_rows = self.rows::<PropertyMapTableRow>(l.property_map)?;
        for (i, row) in map_rows.iter().enumerate() {
            let next = map_rows.get(i + 1).map(|n| n.property_list.0);
            let parent = get(&self.t.type_defs, row.parent.0, "TypeDef")?;
            parent.get_mut().properties = range(
                &self.t.properties,
                &self.ptrs.properties,
                row.property_list.0,
                next,
            )?;
        }
        Ok(())
    }

    fn load_event_map(&mut self) -> Result<()> {
        let l = self.locations;
        let map_rows = self.rows::<EventMapTableRow>(l.event_map)?;
        for (i, row) in map_rows.iter().enumerate() {
            let next = map_rows.get(i + 1).map(|n| n.event_list.0);
            let parent = get(&self.t.type_defs, row.parent.0, "TypeDef")?;
            parent.get_mut().events =
                range(&self.t.events, &self.ptrs.events, row.event_list.0, next)?;
        }
        Ok(())
    }

    fn embedded_resource(&self, offset: u32) -> Result<Vec<u8>> {
        let dir = &self.md.cor20_header.resources;
        // `offset` comes from an untrusted ManifestResource row, so a plain
        // `u32 + u32` could wrap and point at an unrelated, in-bounds RVA.
        let rva = dir
            .virtual_address
            .checked_add(offset)
            .ok_or(HaoError::BadImageFormat(
                "resource offset overflows the resource directory RVA",
            ))?;
        let mut reader = self.md.pe_image.create_reader(rva, None)?;
        let len: u32 = reader.read()?;
        Ok(reader.read_slice(len as usize)?.to_vec())
    }

    fn load_bodies(&self, rvas: &[u32]) -> Result<()> {
        if self.options.skip_method_bodies {
            return Ok(());
        }
        for (method, rva) in self.t.methods.iter().zip(rvas) {
            let is_il = {
                let m = method.get();
                m.impl_flags & MethodImplFlags::CodeTypeMask == MethodImplFlags::IL
                    && !m.flags.contains(MethodFlags::Abstract)
            };
            if *rva == 0 || !is_il {
                continue;
            }
            let data = self
                .md
                .pe_image
                .create_reader(*rva, None)?
                .remaining_slice();
            let body = BodyReader::new(data, self).read()?;
            method.get_mut().body = Some(body);
        }
        Ok(())
    }

    fn entry_point(&self) -> Result<Option<Entry<Method>>> {
        let cor20 = &self.md.cor20_header;
        let token = cor20.entrypoint_token_or_rva;
        if cor20.flags.contains(Cor20Flags::NATIVE_ENTRYPOINT) || token >> 24 != 0x06 {
            return Ok(None);
        }
        get_opt(&self.t.methods, token & 0x00FF_FFFF, "Method")
    }
}

enum SecurityOwner {
    TypeDef(Entry<TypeDef>, usize),
    Method(Entry<Method>, usize),
    Assembly(Entry<Assembly>, usize),
}

impl SecurityOwner {
    fn push_attribute(&self, attribute: CustomAttribute) {
        match self {
            Self::TypeDef(e, i) => e.get_mut().security[*i].custom_attributes.push(attribute),
            Self::Method(e, i) => e.get_mut().security[*i].custom_attributes.push(attribute),
            Self::Assembly(e, i) => e.get_mut().security[*i].custom_attributes.push(attribute),
        }
    }
}

fn field_initial_value_size(ty: &TypeSig) -> Option<usize> {
    match ty.unmodified() {
        TypeSig::Primitive(p) => p.size(),
        TypeSig::ValueType(ty) => {
            // Resolves a TypeRef to its definition only when the referenced
            // assembly is loaded; an unresolved external value type yields None
            // (handled leniently by the FieldRVA loader).
            let def = ty.resolve()?;
            let def = def.get();
            if let Some(layout) = def.class_layout.filter(|l| l.class_size > 0) {
                return Some(layout.class_size as usize);
            }
            if def.is_enum() {
                return def
                    .enum_underlying_field()
                    .and_then(|f| field_initial_value_size(&f.get().signature.ty));
            }
            None
        }
        TypeSig::Ptr(_) | TypeSig::FnPtr(_) => None,
        _ => None,
    }
}

impl TokenResolver for Loader<'_> {
    fn type_def_or_ref(&self, coded: u32) -> Result<TypeDefOrRef> {
        let token = CodedToken::<TypeDefOrRefToken>::decode(coded)?;
        Loader::type_def_or_ref(self, token)?
            .ok_or(HaoError::InvalidSignature("null type token", 0))
    }
}

impl BodyResolver for Loader<'_> {
    fn member_token(&self, token: u32) -> Result<MemberToken> {
        let rid = token & 0x00FF_FFFF;
        let t = &self.t;
        Ok(match token >> 24 {
            0x01 => MemberToken::TypeRef(get(&t.type_refs, rid, "TypeRef")?),
            0x02 => MemberToken::TypeDef(get(&t.type_defs, rid, "TypeDef")?),
            0x04 => MemberToken::Field(get(&t.fields, rid, "Field")?),
            0x06 => MemberToken::Method(get(&t.methods, rid, "Method")?),
            0x0A => MemberToken::MemberRef(get(&t.member_refs, rid, "MemberRef")?),
            0x1B => MemberToken::TypeSpec(get(&t.type_specs, rid, "TypeSpec")?),
            0x2B => MemberToken::MethodSpec(get(&t.method_specs, rid, "MethodSpec")?),
            _ => return Err(HaoError::InvalidToken(token)),
        })
    }

    fn user_string(&self, token: u32) -> Result<String> {
        if token >> 24 != 0x70 {
            return Err(HaoError::InvalidToken(token));
        }
        self.streams
            .user_strings_stream
            .as_ref()
            .ok_or(HaoError::BadImageFormat("No user strings stream (#US)"))?
            .read_string(token & 0x00FF_FFFF)
    }

    fn stand_alone_sig(&self, token: u32) -> Result<StandAloneSig> {
        if token >> 24 != 0x11 {
            return Err(HaoError::InvalidToken(token));
        }
        let offset = (token & 0x00FF_FFFF)
            .checked_sub(1)
            .and_then(|i| self.t.stand_alone_sigs.get(i as usize))
            .ok_or(HaoError::InvalidToken(token))?;
        self.signature(*offset)?.read_stand_alone_sig()
    }
}
