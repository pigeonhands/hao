//! [`ModuleWriter::build`]: turns the module's definitions into table rows.

use pewter::pe::definition::align_up;

use super::*;

use crate::{
    dotnet::{
        entries::*,
        il::encode_body,
        md::{
            streams::tables_stream::{coded_tokens::*, *},
            MDToken,
        },
        signature::StandAloneSig,
    },
    error::Result,
};

impl<'m> ModuleWriter<'m> {
    pub(super) fn build(&mut self) -> Result<Vec<(HasDeclSecurityToken, u32, DeclSecurity)>> {
        let module = self.module;
        let preserve = self.preserve_rids;
        // In preserve mode every table is walked in ascending original RID, so
        // each entry is reassigned its original RID and tokens stay stable.
        let types = if preserve {
            preserve::ordered_types(module)
        } else {
            module.all_types()
        };

        for ty in &types {
            self.type_defs.add_owned(ty, "TypeDef")?;
            let ty = ty.get();
            for f in &ty.fields {
                self.fields.add_owned(f, "Field")?;
            }
            for m in &ty.methods {
                self.methods.add_owned(m, "Method")?;
                let method = m.get();
                let mut params: Vec<&Entry<Param>> = method.params.iter().collect();
                params.sort_by_key(|p| p.get().sequence);
                for p in params {
                    self.params.add_owned(p, "Param")?;
                }
            }
            for p in &ty.properties {
                self.properties.add_owned(p, "Property")?;
            }
            for e in &ty.events {
                self.events.add_owned(e, "Event")?;
            }
        }
        for e in preserve::order(&module.assembly_refs, preserve) {
            self.assembly_refs.add(&e);
        }
        for e in preserve::order(&module.module_refs, preserve) {
            self.module_refs.add(&e);
        }
        for e in preserve::order(&module.type_refs, preserve) {
            self.type_refs.add(&e);
        }
        for e in preserve::order(&module.type_specs, preserve) {
            self.type_specs.add(&e);
        }
        for e in preserve::order(&module.member_refs, preserve) {
            self.member_refs.add(&e);
        }
        for e in preserve::order(&module.method_specs, preserve) {
            self.method_specs.add(&e);
        }
        for e in preserve::order(&module.files, preserve) {
            self.files.add(&e);
        }
        for e in preserve::order(&module.exported_types, preserve) {
            self.exported_types.add(&e);
        }

        {
            let m = module.module.get();
            let row = ModulesTableRow {
                generation: m.generation,
                name: self.string(&m.name)?,
                mvid: GuidStreamOffset(self.guids.add(&m.mvid)),
                enc_id: GuidStreamOffset(self.guids.add(&m.enc_id)),
                enc_base_id: GuidStreamOffset(self.guids.add(&m.enc_base_id)),
            };
            self.rows.module.push(row);
            self.custom_attributes(HasCustomAttributeToken::Module, 1, &m.custom_attributes)?;
        }

        let mut field_cursor = 1;
        let mut method_cursor = 1;
        for ty in &types {
            let ty = ty.get();
            let extends = match &ty.extends {
                Some(e) => self.type_def_or_ref(e)?,
                None => CodedToken::new(TypeDefOrRefToken::TypeDef, 0),
            };
            let row = TypeDefTableRow {
                flags: ty.flags,
                name: self.string(&ty.name)?,
                namespace: self.string(&ty.namespace)?,
                extends,
                field_list: FieldTableOffset::new(field_cursor),
                method_list: MethodTableOffset::new(method_cursor),
            };
            self.rows.type_def.push(row);
            field_cursor += ty.fields.len() as u32;
            method_cursor += ty.methods.len() as u32;
        }

        for i in 0..self.fields.list.len() {
            let field = self.fields.list[i].clone();
            let f = field.get();
            let signature = self.sig_blob(|w| w.write_field_sig(&f.signature))?;
            let row = FieldTableRow {
                flags: f.flags,
                name: self.string(&f.name)?,
                signature,
            };
            self.rows.field.push(row);
        }

        let mut param_cursor = 1;
        for i in 0..self.methods.list.len() {
            let method = self.methods.list[i].clone();
            let m = method.get();
            let signature = self.sig_blob(|w| w.write_method_sig(&m.signature))?;
            let rva = match &m.body {
                Some(body) => {
                    let bytes = encode_body(body, !m.signature.ret.is_void(), self)?;
                    let align = if bytes.first().is_some_and(|b| b & 3 == 2) {
                        1
                    } else {
                        4
                    };
                    self.code.resize(align_up(self.code.len(), align), 0);
                    let rva = self.section_rva + self.code.len() as u32;
                    self.code.extend_from_slice(&bytes);
                    rva
                }
                None => 0,
            };
            let row = MethodTableRow {
                rva,
                impl_flags: m.impl_flags,
                flags: m.flags,
                name: self.string(&m.name)?,
                signature,
                param_list: ParamTableOffset::new(param_cursor),
            };
            self.rows.method.push(row);
            param_cursor += m.params.len() as u32;
        }

        for i in 0..self.params.list.len() {
            let param = self.params.list[i].clone();
            let p = param.get();
            let row = ParamTableRow {
                flags: p.flags,
                sequence: p.sequence,
                name: self.string(&p.name)?,
            };
            self.rows.param.push(row);
        }

        let mut owners: Vec<(CodedToken<TypeOrMethodDefToken>, Entry<GenericParam>)> = Vec::new();
        for (i, ty) in types.iter().enumerate() {
            for gp in &ty.get().generic_params {
                owners.push((
                    CodedToken::new(TypeOrMethodDefToken::TypeDef, i as u32 + 1),
                    gp.clone(),
                ));
            }
        }
        for (i, m) in self.methods.list.iter().enumerate() {
            for gp in &m.get().generic_params {
                owners.push((
                    CodedToken::new(TypeOrMethodDefToken::Method, i as u32 + 1),
                    gp.clone(),
                ));
            }
        }
        owners.sort_by_key(|(owner, gp)| (owner.encode(), gp.get().number));
        for (owner, gp) in &owners {
            self.generic_params.add_owned(gp, "GenericParam")?;
            let g = gp.get();
            let row = GenericParamTableRow {
                number: g.number,
                flags: g.flags,
                owner: *owner,
                name: self.string(&g.name)?,
                kind: None,
            };
            self.rows.generic_param.push(row);
        }

        let mut security = Vec::new();

        let enclosing_types = module.enclosing_types();
        for (i, ty_entry) in types.iter().enumerate() {
            let rid = i as u32 + 1;
            let ty = ty_entry.get();
            if let Some(parent) = enclosing_types.get(&ty_entry.key()) {
                let enclosing = self.type_def_rid(parent)?;
                self.rows.nested_class.push(NestedClassTableRow {
                    nested_class: TypeDefTableOffset::new(rid),
                    enclosing_class: TypeDefTableOffset::new(enclosing),
                });
            }
            for interface in &ty.interfaces {
                let token = self.type_def_or_ref(&interface.interface)?;
                self.rows.interface_impl.push(InterfaceImplTableRow {
                    class: TypeDefTableOffset::new(rid),
                    interface: token,
                });
                let impl_rid = self.rows.interface_impl.len() as u32;
                self.custom_attributes(
                    HasCustomAttributeToken::InterfaceImpl,
                    impl_rid,
                    &interface.custom_attributes,
                )?;
            }
            if let Some(layout) = ty.class_layout {
                self.rows.class_layout.push(ClassLayoutTableRow {
                    packing_size: layout.packing_size,
                    class_size: layout.class_size,
                    parent: TypeDefTableOffset::new(rid),
                });
            }
            for method_impl in &ty.method_impls {
                let row = MethodImplTableRow {
                    class: TypeDefTableOffset::new(rid),
                    method_body: self.method_def_or_ref(&method_impl.body)?,
                    method_declaration: self.method_def_or_ref(&method_impl.declaration)?,
                };
                self.rows.method_impl.push(row);
            }
            if let Some(first) = ty.properties.first() {
                self.rows.property_map.push(PropertyMapTableRow {
                    parent: TypeDefTableOffset::new(rid),
                    property_list: PropertyTableOffset::new(self.properties.get(first).unwrap()),
                });
            }
            if let Some(first) = ty.events.first() {
                self.rows.event_map.push(EventMapTableRow {
                    parent: TypeDefTableOffset::new(rid),
                    event_list: EventTableOffset::new(self.events.get(first).unwrap()),
                });
            }
            for s in &ty.security {
                security.push((HasDeclSecurityToken::TypeDef, rid, s.clone()));
            }
            self.custom_attributes(HasCustomAttributeToken::TypeDef, rid, &ty.custom_attributes)?;
        }

        for i in 0..self.fields.list.len() {
            let field = self.fields.list[i].clone();
            let rid = i as u32 + 1;
            let f = field.get();
            self.constant(HasConstantToken::Field, rid, &f.constant)?;
            self.marshal(HasFieldMarshalToken::Field, rid, &f.marshal)?;
            self.impl_map(MemberForwardedToken::Field, rid, &f.impl_map)?;
            if let Some(offset) = f.offset {
                self.rows.field_layout.push(FieldLayoutTableRow {
                    offset,
                    field: FieldTableOffset::new(rid),
                });
            }
            if let Some(data) = &f.initial_value {
                self.field_data
                    .resize(align_up(self.field_data.len(), 8), 0);
                let offset = self.field_data.len() as u32;
                self.field_data.extend_from_slice(data);
                self.pending_field_rvas.push((rid, offset));
            }
            self.custom_attributes(HasCustomAttributeToken::Field, rid, &f.custom_attributes)?;
        }

        for i in 0..self.methods.list.len() {
            let method = self.methods.list[i].clone();
            let rid = i as u32 + 1;
            let m = method.get();
            self.impl_map(MemberForwardedToken::Method, rid, &m.impl_map)?;
            for s in &m.security {
                security.push((HasDeclSecurityToken::Method, rid, s.clone()));
            }
            self.custom_attributes(HasCustomAttributeToken::Method, rid, &m.custom_attributes)?;
        }

        for i in 0..self.params.list.len() {
            let param = self.params.list[i].clone();
            let rid = i as u32 + 1;
            let p = param.get();
            self.constant(HasConstantToken::Param, rid, &p.constant)?;
            self.marshal(HasFieldMarshalToken::Param, rid, &p.marshal)?;
            self.custom_attributes(HasCustomAttributeToken::Param, rid, &p.custom_attributes)?;
        }

        for i in 0..self.properties.list.len() {
            let property = self.properties.list[i].clone();
            let rid = i as u32 + 1;
            let p = property.get();
            let signature = self.sig_blob(|w| w.write_property_sig(&p.signature))?;
            let row = PropertyTableRow {
                prop_flags: p.flags,
                name: self.string(&p.name)?,
                ty: signature,
            };
            self.rows.property.push(row);
            self.constant(HasConstantToken::Property, rid, &p.constant)?;
            let association = CodedToken::new(HasSemanticToken::Property, rid);
            let semantics = p
                .setter
                .iter()
                .map(|m| (MethodSemanticsFlags::Setter, m))
                .chain(p.getter.iter().map(|m| (MethodSemanticsFlags::Getter, m)))
                .chain(
                    p.other_methods
                        .iter()
                        .map(|m| (MethodSemanticsFlags::Other, m)),
                );
            for (semantic, method) in semantics {
                self.rows.method_semantics.push(MethodSemanticsTableRow {
                    semantic,
                    method: MethodTableOffset::new(self.method_rid(method)?),
                    association,
                });
            }
            self.custom_attributes(HasCustomAttributeToken::Property, rid, &p.custom_attributes)?;
        }

        for i in 0..self.events.list.len() {
            let event = self.events.list[i].clone();
            let rid = i as u32 + 1;
            let e = event.get();
            let event_type = match &e.event_type {
                Some(t) => self.type_def_or_ref(t)?,
                None => CodedToken::new(TypeDefOrRefToken::TypeDef, 0),
            };
            let row = EventTableRow {
                event_flags: e.flags,
                name: self.string(&e.name)?,
                event_type,
            };
            self.rows.event.push(row);
            let association = CodedToken::new(HasSemanticToken::Event, rid);
            let semantics = e
                .add
                .iter()
                .map(|m| (MethodSemanticsFlags::AddOn, m))
                .chain(e.remove.iter().map(|m| (MethodSemanticsFlags::RemoveOn, m)))
                .chain(e.fire.iter().map(|m| (MethodSemanticsFlags::Fire, m)))
                .chain(
                    e.other_methods
                        .iter()
                        .map(|m| (MethodSemanticsFlags::Other, m)),
                );
            for (semantic, method) in semantics {
                self.rows.method_semantics.push(MethodSemanticsTableRow {
                    semantic,
                    method: MethodTableOffset::new(self.method_rid(method)?),
                    association,
                });
            }
            self.custom_attributes(HasCustomAttributeToken::Event, rid, &e.custom_attributes)?;
        }

        for i in 0..self.generic_params.list.len() {
            let gp = self.generic_params.list[i].clone();
            let rid = i as u32 + 1;
            let g = gp.get();
            for constraint in &g.constraints {
                let token = self.type_def_or_ref(&constraint.constraint)?;
                self.rows
                    .generic_param_constraint
                    .push(GenericParamConstraintTableRow {
                        owner: GenericParamTableOffset::new(rid),
                        constraint: token,
                    });
                let constraint_rid = self.rows.generic_param_constraint.len() as u32;
                self.custom_attributes(
                    HasCustomAttributeToken::GenericParamConstraint,
                    constraint_rid,
                    &constraint.custom_attributes,
                )?;
            }
            self.custom_attributes(
                HasCustomAttributeToken::GenericParam,
                rid,
                &g.custom_attributes,
            )?;
        }

        if let Some(assembly) = &module.assembly {
            let a = assembly.get();
            let row = AssemblyTableRow {
                hash_alg_id: a.hash_alg_id,
                major_version: a.version.major,
                minor_version: a.version.minor,
                build_number: a.version.build,
                revision_number: a.version.revision,
                flags: a.flags,
                public_key: self.blob(&a.public_key)?,
                name: self.string(&a.name)?,
                locale: self.string(&a.culture)?,
            };
            self.rows.assembly.push(row);
            for s in &a.security {
                security.push((HasDeclSecurityToken::Assembly, 1, s.clone()));
            }
            self.custom_attributes(HasCustomAttributeToken::Assembly, 1, &a.custom_attributes)?;
        }

        for (i, resource) in module.resources.iter().enumerate() {
            let r = resource.get();
            let (offset, implementation) = match &r.data {
                ResourceData::Embedded(data) => {
                    self.resources.resize(align_up(self.resources.len(), 8), 0);
                    let offset = self.resources.len() as u32;
                    self.resources
                        .extend_from_slice(&(data.len() as u32).to_le_bytes());
                    self.resources.extend_from_slice(data);
                    (offset, CodedToken::new(ImplementationToken::File, 0))
                }
                ResourceData::Linked {
                    implementation,
                    offset,
                } => (*offset, self.implementation(&Some(implementation.clone()))),
            };
            let row = ManifestResourceTableRow {
                offset,
                flags: r.flags,
                name: self.string(&r.name)?,
                implementation,
            };
            self.rows.manifest_resource.push(row);
            self.custom_attributes(
                HasCustomAttributeToken::ManifestResource,
                i as u32 + 1,
                &r.custom_attributes,
            )?;
        }

        for attributes in &module.stand_alone_sig_attributes {
            let signature = match &attributes.signature {
                StandAloneSig::Locals(locals) => self.sig_blob(|w| w.write_local_sig(locals))?,
                StandAloneSig::Method(method) => self.sig_blob(|w| w.write_method_sig(method))?,
            };
            let rid = MDToken::from(self.stand_alone_sig(signature)).rid();
            self.custom_attributes(
                HasCustomAttributeToken::StandAloneSig,
                rid,
                &attributes.custom_attributes,
            )?;
        }

        Ok(security)
    }
}
