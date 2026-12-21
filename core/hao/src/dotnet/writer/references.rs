//! Reference-table rows (`TypeRef`, `MemberRef`, `TypeSpec`, `MethodSpec`, ...)
//! for entries registered while other rows were built.

use super::*;

use crate::{
    dotnet::{
        entries::*,
        md::streams::tables_stream::{coded_tokens::*, *},
    },
    error::Result,
};

impl<'m> ModuleWriter<'m> {
    /// Builds rows for reference tables, including entries registered while
    /// building other rows, until nothing new is added.
    pub(super) fn flush_references(&mut self) -> Result<()> {
        loop {
            let mut progress = false;

            while self.rows.assembly_ref.len() < self.assembly_refs.list.len() {
                let rid = self.rows.assembly_ref.len() as u32 + 1;
                let entry = self.assembly_refs.list[rid as usize - 1].clone();
                let a = entry.get();
                let row = AssemblyRefTableRow {
                    major_version: a.version.major,
                    minor_version: a.version.minor,
                    build_number: a.version.build,
                    revision_number: a.version.revision,
                    flags: a.flags,
                    public_key_or_token: self.blob(&a.public_key_or_token)?,
                    name: self.string(&a.name)?,
                    locale: self.string(&a.culture)?,
                    hash_value: self.blob(&a.hash_value)?,
                };
                self.rows.assembly_ref.push(row);
                self.custom_attributes(
                    HasCustomAttributeToken::AssemblyRef,
                    rid,
                    &a.custom_attributes,
                )?;
                progress = true;
            }

            while self.rows.module_ref.len() < self.module_refs.list.len() {
                let rid = self.rows.module_ref.len() as u32 + 1;
                let entry = self.module_refs.list[rid as usize - 1].clone();
                let m = entry.get();
                let row = ModuleRefTableRow {
                    name: self.string(&m.name)?,
                };
                self.rows.module_ref.push(row);
                self.custom_attributes(
                    HasCustomAttributeToken::ModuleRef,
                    rid,
                    &m.custom_attributes,
                )?;
                progress = true;
            }

            while self.rows.type_ref.len() < self.type_refs.list.len() {
                let rid = self.rows.type_ref.len() as u32 + 1;
                let entry = self.type_refs.list[rid as usize - 1].clone();
                let t = entry.get();
                let resolution_scope = match &t.scope {
                    None => CodedToken::new(ResolutionScopeToken::Module, 0),
                    Some(ResolutionScope::Module(_)) => {
                        CodedToken::new(ResolutionScopeToken::Module, 1)
                    }
                    Some(ResolutionScope::ModuleRef(m)) => {
                        CodedToken::new(ResolutionScopeToken::ModuleRef, self.module_refs.add(m))
                    }
                    Some(ResolutionScope::AssemblyRef(a)) => CodedToken::new(
                        ResolutionScopeToken::AssemblyRef,
                        self.assembly_refs.add(a),
                    ),
                    Some(ResolutionScope::TypeRef(r)) => {
                        CodedToken::new(ResolutionScopeToken::TypeRef, self.type_refs.add(r))
                    }
                };
                let row = TypeRefTableRow {
                    resolution_scope,
                    name: self.string(&t.name)?,
                    namespace: self.string(&t.namespace)?,
                };
                self.rows.type_ref.push(row);
                self.custom_attributes(
                    HasCustomAttributeToken::TypeRef,
                    rid,
                    &t.custom_attributes,
                )?;
                progress = true;
            }

            while self.rows.type_spec.len() < self.type_specs.list.len() {
                let rid = self.rows.type_spec.len() as u32 + 1;
                let entry = self.type_specs.list[rid as usize - 1].clone();
                let t = entry.get();
                let signature = self.sig_blob(|w| w.write_type(&t.signature))?;
                self.rows.type_spec.push(TypeSpecTableRow {
                    signature: BlobStreamOffsetTypeSpec(signature.0),
                });
                self.custom_attributes(
                    HasCustomAttributeToken::TypeSpec,
                    rid,
                    &t.custom_attributes,
                )?;
                progress = true;
            }

            while self.rows.member_ref.len() < self.member_refs.list.len() {
                let rid = self.rows.member_ref.len() as u32 + 1;
                let entry = self.member_refs.list[rid as usize - 1].clone();
                let m = entry.get();
                let class = match &m.parent {
                    MemberRefParent::TypeDef(t) => {
                        CodedToken::new(MemberRefParentToken::TypeDef, self.type_def_rid(t)?)
                    }
                    MemberRefParent::TypeRef(t) => {
                        CodedToken::new(MemberRefParentToken::TypeRef, self.type_refs.add(t))
                    }
                    MemberRefParent::ModuleRef(t) => {
                        CodedToken::new(MemberRefParentToken::ModuleRef, self.module_refs.add(t))
                    }
                    MemberRefParent::Method(t) => {
                        CodedToken::new(MemberRefParentToken::Method, self.method_rid(t)?)
                    }
                    MemberRefParent::TypeSpec(t) => {
                        CodedToken::new(MemberRefParentToken::TypeSpec, self.type_specs.add(t))
                    }
                };
                let signature = self.sig_blob(|w| w.write_member_ref_sig(&m.signature))?;
                let row = MemberRefTableRow {
                    class,
                    name: self.string(&m.name)?,
                    signature,
                };
                self.rows.member_ref.push(row);
                self.custom_attributes(
                    HasCustomAttributeToken::MemberRef,
                    rid,
                    &m.custom_attributes,
                )?;
                progress = true;
            }

            while self.rows.method_spec.len() < self.method_specs.list.len() {
                let rid = self.rows.method_spec.len() as u32 + 1;
                let entry = self.method_specs.list[rid as usize - 1].clone();
                let m = entry.get();
                let method = self.method_def_or_ref(&m.method)?;
                let instantiation = self.sig_blob(|w| w.write_method_spec_sig(&m.instantiation))?;
                self.rows.method_spec.push(MethodSpecTableRow {
                    method,
                    instantiation,
                });
                self.custom_attributes(
                    HasCustomAttributeToken::MethodSpec,
                    rid,
                    &m.custom_attributes,
                )?;
                progress = true;
            }

            while self.rows.file.len() < self.files.list.len() {
                let rid = self.rows.file.len() as u32 + 1;
                let entry = self.files.list[rid as usize - 1].clone();
                let f = entry.get();
                let row = FileTableRow {
                    flags: f.flags,
                    name: self.string(&f.name)?,
                    hash_value: self.blob(&f.hash_value)?,
                };
                self.rows.file.push(row);
                self.custom_attributes(HasCustomAttributeToken::File, rid, &f.custom_attributes)?;
                progress = true;
            }

            while self.rows.exported_type.len() < self.exported_types.list.len() {
                let rid = self.rows.exported_type.len() as u32 + 1;
                let entry = self.exported_types.list[rid as usize - 1].clone();
                let e = entry.get();
                let implementation = self.implementation(&e.implementation);
                let row = ExportedTypeTableRow {
                    flags: e.flags,
                    type_def_id: e.type_def_id,
                    type_name: self.string(&e.name)?,
                    type_namespace: self.string(&e.namespace)?,
                    implementation,
                };
                self.rows.exported_type.push(row);
                self.custom_attributes(
                    HasCustomAttributeToken::ExportedType,
                    rid,
                    &e.custom_attributes,
                )?;
                progress = true;
            }

            if !progress {
                return Ok(());
            }
        }
    }
}
