//! Filling placeholder entries from their metadata table rows.
//!
//! [`Loader::fill`] is a dispatcher that calls one `load_<table>` step per
//! metadata table, in dependency order, turning the raw rows into the entry
//! graph. Kept out of the loader's root module so each is easy to find.

use super::*;

impl<'a> Loader<'a> {
    /// Fills every placeholder entry from its table row, in dependency order,
    /// returning the method-body RVAs (aligned with `self.t.methods`). Each
    /// table is a focused `load_*` step.
    pub(super) fn fill(&mut self) -> Result<Vec<u32>> {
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
                None => ResourceData::Embedded(match self.embedded_resource(row.offset) {
                    Ok(data) => data,
                    Err(error) if self.options.strict_resources => return Err(error),
                    Err(_) => Vec::new(),
                }),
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
}
