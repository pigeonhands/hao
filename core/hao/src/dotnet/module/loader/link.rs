//! The link phase: wires every metadata table's rows into the entry graph.
//! An `impl Loader` block kept out of `mod.rs` because it is large; it reaches
//! the parent module's private helpers (`get`, `self.rows`, ...) as a descendant.

use super::{field_initial_value_size, get, Loader, SecurityOwner};
use crate::{
    dotnet::{
        entries::*,
        md::streams::tables_stream::{coded_tokens::*, *},
        signature::ElementType,
    },
    error::{HaoError, Result},
};

/// How many bytes of field initializers a module may have for each byte of its
/// file. Initializers are normally distinct parts of the file, so they total
/// less than it; the rest is room for fields that share data and for the
/// zero-filled end of a section, which the file doesn't store. Without a limit
/// a few rows could claim a section's whole virtual size each.
const MAX_INITIALIZER_BYTES_PER_FILE_BYTE: usize = 4;

/// How many bytes of field initializers any module may have, however small its
/// file: a large zero-filled field takes no room in one.
const ALWAYS_ALLOWED_INITIALIZER_BYTES: usize = 16 << 20;

impl Loader<'_> {
    pub(super) fn link(&mut self) -> Result<()> {
        self.link_nested_classes()?;
        self.link_member_owners();
        let interface_impls = self.link_interfaces()?;
        self.link_constants()?;
        self.link_field_marshal()?;
        let decl_security = self.link_decl_security()?;
        self.link_class_layout()?;
        self.link_field_layout()?;
        self.link_method_semantics()?;
        self.link_method_impls()?;
        self.link_impl_map()?;
        self.link_field_rvas()?;
        self.link_generic_params()?;
        let constraints = self.link_generic_param_constraints()?;
        self.link_custom_attributes(&interface_impls, &decl_security, &constraints)
    }

    /// NestedClass: `declaring_type`/`nested_types` links, and the top-level set.
    ///
    /// The links always form a forest: a row that would nest a type a second
    /// time, or close a cycle (a type enclosing itself, directly or through
    /// its enclosing types), is skipped and the type stays where it was.
    fn link_nested_classes(&mut self) -> Result<()> {
        let l = self.locations;
        let mut is_nested = vec![false; self.t.type_defs.len()];
        for row in self.rows::<NestedClassTableRow>(l.nested_class)? {
            let nested = get(&self.t.type_defs, row.nested_class.0, "TypeDef")?;
            let enclosing = get(&self.t.type_defs, row.enclosing_class.0, "TypeDef")?;
            let nested_index = row.nested_class.0 as usize - 1;
            if is_nested[nested_index] || encloses(&nested, &enclosing) {
                continue;
            }
            nested.get_mut().declaring_type = enclosing.downgrade();
            enclosing.get_mut().nested_types.push(nested);
            is_nested[nested_index] = true;
        }
        self.t.top_level_types = self
            .t
            .type_defs
            .iter()
            .zip(is_nested)
            .filter(|(_, nested)| !nested)
            .map(|(t, _)| t.clone())
            .collect();
        Ok(())
    }

    /// Back-link every field and method to its declaring type.
    fn link_member_owners(&mut self) {
        for ty in &self.t.type_defs {
            let weak = ty.downgrade();
            let ty = ty.get();
            for f in &ty.fields {
                f.get_mut().declaring_type = weak.clone();
            }
            for m in &ty.methods {
                m.get_mut().declaring_type = weak.clone();
            }
        }
    }

    /// InterfaceImpl. Returns `(class, interface index)` for the attribute pass.
    fn link_interfaces(&mut self) -> Result<Vec<(Entry<TypeDef>, usize)>> {
        let l = self.locations;
        let mut interface_impls = Vec::new();
        for row in self.rows::<InterfaceImplTableRow>(l.interface_impl)? {
            let class = get(&self.t.type_defs, row.class.0, "TypeDef")?;
            let interface = self
                .type_def_or_ref(row.interface)?
                .ok_or(HaoError::InvalidEntryReference("InterfaceImpl", 0))?;
            let index = class.get().interfaces.len();
            class
                .get_mut()
                .interfaces
                .push(InterfaceImpl::new(interface));
            interface_impls.push((class, index));
        }
        Ok(interface_impls)
    }

    /// Constant: Field / Param / Property default values.
    fn link_constants(&mut self) -> Result<()> {
        let l = self.locations;
        for row in self.rows::<ConstantTableRow>(l.constant)? {
            let constant = Constant {
                element_type: ElementType::from_repr(row.ty)
                    .ok_or(HaoError::InvalidSignatureElementType(row.ty, 0))?,
                value: self.blob(row.value)?.to_vec(),
            };
            let rid = row.parent.rid;
            match row.parent.target {
                HasConstantToken::Field => {
                    get(&self.t.fields, rid, "Field")?.get_mut().constant = Some(constant)
                }
                HasConstantToken::Param => {
                    get(&self.t.params, rid, "Param")?.get_mut().constant = Some(constant)
                }
                HasConstantToken::Property => {
                    get(&self.t.properties, rid, "Property")?.get_mut().constant = Some(constant)
                }
            }
        }
        Ok(())
    }

    /// FieldMarshal: Field / Param marshalling descriptors.
    fn link_field_marshal(&mut self) -> Result<()> {
        let l = self.locations;
        for row in self.rows::<FieldMarshalTableRow>(l.field_marshal)? {
            let marshal = Some(self.blob(row.native_type)?.to_vec());
            let rid = row.parent.rid;
            match row.parent.target {
                HasFieldMarshalToken::Field => {
                    get(&self.t.fields, rid, "Field")?.get_mut().marshal = marshal
                }
                HasFieldMarshalToken::Param => {
                    get(&self.t.params, rid, "Param")?.get_mut().marshal = marshal
                }
            }
        }
        Ok(())
    }

    /// DeclSecurity. Returns the owners for the attribute pass.
    fn link_decl_security(&mut self) -> Result<Vec<SecurityOwner>> {
        let l = self.locations;
        let mut decl_security = Vec::new();
        for row in self.rows::<DeclSecurityTableRow>(l.decl_security)? {
            let security = DeclSecurity {
                action: row.action,
                permission_set: self.blob(row.permission_set)?.to_vec(),
                custom_attributes: Vec::new(),
            };
            let rid = row.parent.rid;
            let owner = match row.parent.target {
                HasDeclSecurityToken::TypeDef => {
                    let ty = get(&self.t.type_defs, rid, "TypeDef")?;
                    let index = ty.get().security.len();
                    ty.get_mut().security.push(security);
                    SecurityOwner::TypeDef(ty, index)
                }
                HasDeclSecurityToken::Method => {
                    let m = get(&self.t.methods, rid, "Method")?;
                    let index = m.get().security.len();
                    m.get_mut().security.push(security);
                    SecurityOwner::Method(m, index)
                }
                HasDeclSecurityToken::Assembly => {
                    let a = get(&self.t.assembly, rid, "Assembly")?;
                    let index = a.get().security.len();
                    a.get_mut().security.push(security);
                    SecurityOwner::Assembly(a, index)
                }
            };
            decl_security.push(owner);
        }
        Ok(decl_security)
    }

    /// ClassLayout: packing/size on a TypeDef.
    fn link_class_layout(&mut self) -> Result<()> {
        let l = self.locations;
        for row in self.rows::<ClassLayoutTableRow>(l.class_layout)? {
            get(&self.t.type_defs, row.parent.0, "TypeDef")?
                .get_mut()
                .class_layout = Some(ClassLayout {
                packing_size: row.packing_size,
                class_size: row.class_size,
            });
        }
        Ok(())
    }

    /// FieldLayout: explicit field offsets.
    fn link_field_layout(&mut self) -> Result<()> {
        let l = self.locations;
        for row in self.rows::<FieldLayoutTableRow>(l.field_layout)? {
            get(&self.t.fields, row.field.0, "Field")?.get_mut().offset = Some(row.offset);
        }
        Ok(())
    }

    /// MethodSemantics: Property / Event accessor methods.
    fn link_method_semantics(&mut self) -> Result<()> {
        let l = self.locations;
        for row in self.rows::<MethodSemanticsTableRow>(l.method_semantics)? {
            let method = get(&self.t.methods, row.method.0, "Method")?;
            let rid = row.association.rid;
            let s = row.semantic;
            match row.association.target {
                HasSemanticToken::Property => {
                    let prop = get(&self.t.properties, rid, "Property")?;
                    let mut prop = prop.get_mut();
                    if s.contains(MethodSemanticsFlags::Getter) {
                        prop.getter = Some(method);
                    } else if s.contains(MethodSemanticsFlags::Setter) {
                        prop.setter = Some(method);
                    } else {
                        prop.other_methods.push(method);
                    }
                }
                HasSemanticToken::Event => {
                    let event = get(&self.t.events, rid, "Event")?;
                    let mut event = event.get_mut();
                    if s.contains(MethodSemanticsFlags::AddOn) {
                        event.add = Some(method);
                    } else if s.contains(MethodSemanticsFlags::RemoveOn) {
                        event.remove = Some(method);
                    } else if s.contains(MethodSemanticsFlags::Fire) {
                        event.fire = Some(method);
                    } else {
                        event.other_methods.push(method);
                    }
                }
            }
        }
        Ok(())
    }

    /// MethodImpl: explicit method-override bodies on a TypeDef.
    fn link_method_impls(&mut self) -> Result<()> {
        let l = self.locations;
        for row in self.rows::<MethodImplTableRow>(l.method_impl)? {
            let class = get(&self.t.type_defs, row.class.0, "TypeDef")?;
            let method_impl = MethodImpl {
                body: self.method_def_or_ref(row.method_body)?,
                declaration: self.method_def_or_ref(row.method_declaration)?,
            };
            class.get_mut().method_impls.push(method_impl);
        }
        Ok(())
    }

    /// ImplMap: P/Invoke info on a Field / Method.
    fn link_impl_map(&mut self) -> Result<()> {
        let l = self.locations;
        for row in self.rows::<ImplMapTableRow>(l.impl_map)? {
            let impl_map = Some(ImplMap {
                flags: row.mapping_flags,
                import_name: self.string(row.import_name)?,
                scope: get(&self.t.module_refs, row.import_scope.0, "ModuleRef")?,
            });
            let rid = row.member_forwarded.rid;
            match row.member_forwarded.target {
                MemberForwardedToken::Field => {
                    get(&self.t.fields, rid, "Field")?.get_mut().impl_map = impl_map
                }
                MemberForwardedToken::Method => {
                    get(&self.t.methods, rid, "Method")?.get_mut().impl_map = impl_map
                }
            }
        }
        Ok(())
    }

    /// FieldRVA: static field initializers read from the image. Together they
    /// may take at most [`MAX_INITIALIZER_BYTES_PER_FILE_BYTE`] times the
    /// file's size, or [`ALWAYS_ALLOWED_INITIALIZER_BYTES`] if that is more.
    fn link_field_rvas(&mut self) -> Result<()> {
        let l = self.locations;
        let file_size = self.md.pe_image.pe.file_bytes().len();
        let mut remaining_bytes = file_size
            .saturating_mul(MAX_INITIALIZER_BYTES_PER_FILE_BYTE)
            .max(ALWAYS_ALLOWED_INITIALIZER_BYTES);
        let mut field_rvas = self.rows::<FieldRVATableRow>(l.field_rva)?;
        field_rvas.sort_by_key(|r| r.rva);
        for (i, row) in field_rvas.iter().enumerate() {
            let field = get(&self.t.fields, row.field.0, "Field")?;
            let next_rva = field_rvas
                .get(i + 1)
                .map(|n| n.rva)
                .filter(|n| *n > row.rva);
            let size = field_initial_value_size(&field.get().signature.ty)
                .or_else(|| next_rva.map(|n| (n - row.rva) as usize));
            let size = match size {
                Some(size) => size,
                None if self.options.strict_field_rva => {
                    return Err(HaoError::BadImageFormat(
                        "Could not determine FieldRVA data size",
                    ))
                }
                // Can't size this initializer (an external value type in the
                // last FieldRVA entry). Leave it unset rather than failing to
                // open the module.
                None => continue,
            };
            if size > remaining_bytes {
                if self.options.strict_field_rva {
                    return Err(HaoError::BadImageFormat(
                        "field initializers claim far more data than the file holds",
                    ));
                }
                continue;
            }
            // `read_virtual_slice` (not `create_reader`) so a FieldRVA pointing
            // into a section's zero-filled virtual tail — the virtual-segment
            // trick — reads back as zeroes instead of failing.
            let data = match self.md.pe_image.read_virtual_slice(row.rva, size) {
                Ok(data) => data,
                Err(error) if self.options.strict_field_rva => return Err(error),
                // An RVA outside the image: leave the initializer unset too.
                Err(_) => continue,
            };
            remaining_bytes -= size;
            field.get_mut().initial_value = Some(data);
        }
        Ok(())
    }

    /// GenericParam: link each parameter to its owning TypeDef / Method.
    fn link_generic_params(&mut self) -> Result<()> {
        let l = self.locations;
        for (entry, row) in self
            .t
            .generic_params
            .iter()
            .zip(self.rows::<GenericParamTableRow>(l.generic_param)?)
        {
            let rid = row.owner.rid;
            match row.owner.target {
                TypeOrMethodDefToken::TypeDef => get(&self.t.type_defs, rid, "TypeDef")?
                    .get_mut()
                    .generic_params
                    .push(entry.clone()),
                TypeOrMethodDefToken::Method => get(&self.t.methods, rid, "Method")?
                    .get_mut()
                    .generic_params
                    .push(entry.clone()),
            }
        }
        // The table is meant to be sorted by owner then number, but nothing
        // enforces the number order, so order each owner's list explicitly.
        let by_number = |params: &mut Vec<Entry<GenericParam>>| {
            if params.len() > 1 {
                params.sort_by_key(|p| p.get().number);
            }
        };
        for ty in &self.t.type_defs {
            by_number(&mut ty.get_mut().generic_params);
        }
        for method in &self.t.methods {
            by_number(&mut method.get_mut().generic_params);
        }
        Ok(())
    }

    /// GenericParamConstraint. Returns `(owner, index)` for the attribute pass.
    fn link_generic_param_constraints(&mut self) -> Result<Vec<(Entry<GenericParam>, usize)>> {
        let l = self.locations;
        let mut constraints = Vec::new();
        for row in self.rows::<GenericParamConstraintTableRow>(l.generic_param_constraint)? {
            let owner = get(&self.t.generic_params, row.owner.0, "GenericParam")?;
            let constraint = self
                .type_def_or_ref(row.constraint)?
                .ok_or(HaoError::InvalidEntryReference("GenericParamConstraint", 0))?;
            let index = owner.get().constraints.len();
            owner.get_mut().constraints.push(GenericParamConstraint {
                constraint,
                custom_attributes: Vec::new(),
            });
            constraints.push((owner, index));
        }
        Ok(constraints)
    }

    /// CustomAttribute: attach to every owner kind. The three side tables come
    /// from the interface/decl-security/constraint passes (their rows own the
    /// attribute lists the coded token points into).
    fn link_custom_attributes(
        &mut self,
        interface_impls: &[(Entry<TypeDef>, usize)],
        decl_security: &[SecurityOwner],
        constraints: &[(Entry<GenericParam>, usize)],
    ) -> Result<()> {
        let l = self.locations;
        for row in self.rows::<CustomAttributeTableRow>(l.custom_attribute)? {
            let constructor = match row.ty.target {
                CustomAttributeTypeToken::Method => {
                    CustomAttributeCtor::Method(get(&self.t.methods, row.ty.rid, "Method")?)
                }
                CustomAttributeTypeToken::MemberRef => CustomAttributeCtor::MemberRef(get(
                    &self.t.member_refs,
                    row.ty.rid,
                    "MemberRef",
                )?),
            };
            let attribute = CustomAttribute {
                constructor,
                value: self.blob(row.value)?.to_vec(),
                decoded: Default::default(),
            };
            let rid = row.parent.rid;
            // The owner-table name (used only in the not-found error) is the
            // token's own variant name, via strum.
            let name: &'static str = row.parent.target.into();
            let t = &self.t;
            macro_rules! push {
                ($table:expr) => {
                    get(&$table, rid, name)?
                        .get_mut()
                        .custom_attributes
                        .push(attribute)
                };
            }
            let index = |len: usize| {
                rid.checked_sub(1)
                    .map(|i| i as usize)
                    .filter(|i| *i < len)
                    .ok_or(HaoError::InvalidEntryReference(
                        "CustomAttribute parent",
                        rid as usize,
                    ))
            };
            match row.parent.target {
                HasCustomAttributeToken::Method => push!(t.methods),
                HasCustomAttributeToken::Field => push!(t.fields),
                HasCustomAttributeToken::TypeRef => push!(t.type_refs),
                HasCustomAttributeToken::TypeDef => push!(t.type_defs),
                HasCustomAttributeToken::Param => push!(t.params),
                HasCustomAttributeToken::MemberRef => push!(t.member_refs),
                HasCustomAttributeToken::Module => push!(t.module),
                HasCustomAttributeToken::Property => push!(t.properties),
                HasCustomAttributeToken::Event => push!(t.events),
                HasCustomAttributeToken::ModuleRef => push!(t.module_refs),
                HasCustomAttributeToken::TypeSpec => push!(t.type_specs),
                HasCustomAttributeToken::Assembly => push!(t.assembly),
                HasCustomAttributeToken::AssemblyRef => push!(t.assembly_refs),
                HasCustomAttributeToken::File => push!(t.files),
                HasCustomAttributeToken::ExportedType => push!(t.exported_types),
                HasCustomAttributeToken::ManifestResource => push!(t.resources),
                HasCustomAttributeToken::GenericParam => push!(t.generic_params),
                HasCustomAttributeToken::MethodSpec => push!(t.method_specs),
                HasCustomAttributeToken::InterfaceImpl => {
                    let (class, i) = &interface_impls[index(interface_impls.len())?];
                    class.get_mut().interfaces[*i]
                        .custom_attributes
                        .push(attribute);
                }
                HasCustomAttributeToken::GenericParamConstraint => {
                    let (owner, i) = &constraints[index(constraints.len())?];
                    owner.get_mut().constraints[*i]
                        .custom_attributes
                        .push(attribute);
                }
                HasCustomAttributeToken::DeclSecurity => {
                    decl_security[index(decl_security.len())?].push_attribute(attribute)
                }
                HasCustomAttributeToken::StandAloneSig => {
                    self.push_stand_alone_sig_attribute(rid, attribute)
                }
            }
        }
        Ok(())
    }
}

impl Loader<'_> {
    /// Keeps `attribute` with the signature of StandAloneSig row `rid`. Rows
    /// arrive sorted by parent, so the attributes of one row are adjacent. An
    /// attribute on a missing row, or on one holding no method or locals
    /// signature, is dropped.
    fn push_stand_alone_sig_attribute(&mut self, rid: u32, attribute: CustomAttribute) {
        let Some(offset) = rid
            .checked_sub(1)
            .and_then(|index| self.t.stand_alone_sigs.get(index as usize))
        else {
            return;
        };
        let signature = self
            .signature(*offset)
            .and_then(|mut reader| reader.read_stand_alone_sig());
        let Ok(signature) = signature else {
            return;
        };
        match self.t.stand_alone_sig_attributes.last_mut() {
            Some(last) if last.signature == signature => last.custom_attributes.push(attribute),
            _ => self
                .t
                .stand_alone_sig_attributes
                .push(StandAloneSigAttributes {
                    signature,
                    custom_attributes: vec![attribute],
                }),
        }
    }
}

/// Whether `outer` is `ty` or one of its enclosing types. The links made so
/// far form a forest, so the walk up the declaring types ends.
fn encloses(outer: &Entry<TypeDef>, ty: &Entry<TypeDef>) -> bool {
    let mut current = Some(ty.clone());
    while let Some(t) = current {
        if t.ptr_eq(outer) {
            return true;
        }
        current = t.get().declaring_type.upgrade();
    }
    false
}
