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

mod fill;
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
        // are never the target of a real token. Entries added after loading
        // (rid 0) have no row in the image, so no token can name them.
        fn by_rid<T: Default>(entries: impl Iterator<Item = Entry<T>>) -> Vec<Entry<T>> {
            let mut v: Vec<Entry<T>> = Vec::new();
            for entry in entries {
                let Some(i) = entry.rid().checked_sub(1).map(|i| i as usize) else {
                    continue;
                };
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

/// How many enums deep [`field_initial_value_size`] follows `value__` fields
/// before giving up; real enums have a primitive underlying type, so only a
/// forged self- or mutually-typed enum gets past one level.
const MAX_ENUM_UNDERLYING_DEPTH: usize = 8;

fn field_initial_value_size(ty: &TypeSig) -> Option<usize> {
    field_initial_value_size_at_depth(ty, 0)
}

fn field_initial_value_size_at_depth(ty: &TypeSig, depth: usize) -> Option<usize> {
    match ty.unmodified() {
        TypeSig::Primitive(p) => p.size(),
        TypeSig::ValueType(_) if depth >= MAX_ENUM_UNDERLYING_DEPTH => None,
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
                let underlying = def.enum_underlying_field()?;
                drop(def);
                let underlying = underlying.get().signature.ty.clone();
                return field_initial_value_size_at_depth(&underlying, depth + 1);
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

    fn user_string(&self, token: u32) -> Result<Vec<u16>> {
        if token >> 24 != 0x70 {
            return Err(HaoError::InvalidToken(token));
        }
        self.streams
            .user_strings_stream
            .as_ref()
            .ok_or(HaoError::BadImageFormat("No user strings stream (#US)"))?
            .read_utf16(token & 0x00FF_FFFF)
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
