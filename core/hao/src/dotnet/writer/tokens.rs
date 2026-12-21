//! Interning into the heaps, row-id lookups and coded-token encoding for the
//! rows [`ModuleWriter`] builds, plus small shared rows (attributes, constants,
//! marshalling, P/Invoke maps, standalone signatures).

use super::*;

use crate::{
    dotnet::{
        entries::*,
        il::{BodyEncoder, MemberToken},
        md::streams::tables_stream::{coded_tokens::*, *},
        signature::{MethodSig, SignatureWriter, TokenEncoder, TypeSig},
    },
    error::Result,
};

impl<'m> ModuleWriter<'m> {
    pub(super) fn string(&mut self, value: &str) -> Result<StringsStreamOffset> {
        Ok(StringsStreamOffset(self.strings.add(value)?))
    }

    pub(super) fn blob(&mut self, value: &[u8]) -> Result<BlobStreamOffset> {
        Ok(BlobStreamOffset(self.blobs.add(value)?))
    }

    pub(super) fn sig_blob(
        &mut self,
        f: impl FnOnce(&mut SignatureWriter<Self>) -> Result<()>,
    ) -> Result<BlobStreamOffset> {
        let mut w = SignatureWriter::new(self);
        f(&mut w)?;
        let bytes = w.finish();
        self.blob(&bytes)
    }

    pub(super) fn type_def_rid(&self, ty: &Entry<TypeDef>) -> Result<u32> {
        self.type_defs
            .get(ty)
            .ok_or_else(|| err(format!("type {:?} is not part of the module", ty)))
    }

    fn field_rid(&self, field: &Entry<Field>) -> Result<u32> {
        self.fields
            .get(field)
            .ok_or_else(|| err(format!("field {:?} is not part of the module", field)))
    }

    pub(super) fn method_rid(&self, method: &Entry<Method>) -> Result<u32> {
        self.methods
            .get(method)
            .ok_or_else(|| err(format!("method {:?} is not part of the module", method)))
    }

    pub(super) fn type_def_or_ref(
        &mut self,
        ty: &TypeDefOrRef,
    ) -> Result<CodedToken<TypeDefOrRefToken>> {
        Ok(match ty {
            TypeDefOrRef::TypeDef(t) => {
                CodedToken::new(TypeDefOrRefToken::TypeDef, self.type_def_rid(t)?)
            }
            TypeDefOrRef::TypeRef(t) => {
                CodedToken::new(TypeDefOrRefToken::TypeRef, self.type_refs.add(t))
            }
            TypeDefOrRef::TypeSpec(t) => {
                CodedToken::new(TypeDefOrRefToken::TypeSpec, self.type_specs.add(t))
            }
        })
    }

    pub(super) fn method_def_or_ref(
        &mut self,
        m: &MethodDefOrRef,
    ) -> Result<CodedToken<MethodDefOrRefToken>> {
        Ok(match m {
            MethodDefOrRef::Method(m) => {
                CodedToken::new(MethodDefOrRefToken::Method, self.method_rid(m)?)
            }
            MethodDefOrRef::MemberRef(m) => {
                CodedToken::new(MethodDefOrRefToken::MemberRef, self.member_refs.add(m))
            }
        })
    }

    pub(super) fn implementation(
        &mut self,
        i: &Option<Implementation>,
    ) -> CodedToken<ImplementationToken> {
        match i {
            None => CodedToken::new(ImplementationToken::File, 0),
            Some(Implementation::File(f)) => {
                CodedToken::new(ImplementationToken::File, self.files.add(f))
            }
            Some(Implementation::AssemblyRef(a)) => {
                CodedToken::new(ImplementationToken::AssemblyRef, self.assembly_refs.add(a))
            }
            Some(Implementation::ExportedType(e)) => CodedToken::new(
                ImplementationToken::ExportedType,
                self.exported_types.add(e),
            ),
        }
    }

    pub(super) fn custom_attributes(
        &mut self,
        parent: HasCustomAttributeToken,
        rid: u32,
        attributes: &[CustomAttribute],
    ) -> Result<()> {
        for attribute in attributes {
            let ty = match &attribute.constructor {
                CustomAttributeCtor::Method(m) => {
                    CodedToken::new(CustomAttributeTypeToken::Method, self.method_rid(m)?)
                }
                CustomAttributeCtor::MemberRef(m) => {
                    CodedToken::new(CustomAttributeTypeToken::MemberRef, self.member_refs.add(m))
                }
            };
            let value = self.blob(&attribute.value)?;
            self.rows.custom_attribute.push(CustomAttributeTableRow {
                parent: CodedToken::new(parent, rid),
                ty,
                value,
            });
        }
        Ok(())
    }

    pub(super) fn constant(
        &mut self,
        parent: HasConstantToken,
        rid: u32,
        constant: &Option<Constant>,
    ) -> Result<()> {
        if let Some(c) = constant {
            let value = self.blob(&c.value)?;
            self.rows.constant.push(ConstantTableRow {
                ty: c.element_type as u8,
                padding: 0,
                parent: CodedToken::new(parent, rid),
                value,
            });
        }
        Ok(())
    }

    pub(super) fn marshal(
        &mut self,
        parent: HasFieldMarshalToken,
        rid: u32,
        marshal: &Option<Vec<u8>>,
    ) -> Result<()> {
        if let Some(m) = marshal {
            let native_type = self.blob(m)?;
            self.rows.field_marshal.push(FieldMarshalTableRow {
                parent: CodedToken::new(parent, rid),
                native_type,
            });
        }
        Ok(())
    }

    pub(super) fn impl_map(
        &mut self,
        target: MemberForwardedToken,
        rid: u32,
        impl_map: &Option<ImplMap>,
    ) -> Result<()> {
        if let Some(m) = impl_map {
            let import_name = self.string(&m.import_name)?;
            let import_scope = ModuleRefTableOffset::new(self.module_refs.add(&m.scope));
            self.rows.impl_map.push(ImplMapTableRow {
                mapping_flags: m.flags,
                member_forwarded: CodedToken::new(target, rid),
                import_name,
                import_scope,
            });
        }
        Ok(())
    }

    fn stand_alone_sig(&mut self, signature: BlobStreamOffset) -> u32 {
        let next = self.rows.stand_alone_sig.len() as u32 + 1;
        let rid = *self.stand_alone_sigs.entry(signature.0).or_insert(next);
        if rid == next {
            self.rows
                .stand_alone_sig
                .push(StandAloneSigTableRow { signature });
        }
        0x1100_0000 | rid
    }
}

impl TokenEncoder for ModuleWriter<'_> {
    fn type_def_or_ref(&mut self, ty: &TypeDefOrRef) -> Result<u32> {
        ModuleWriter::type_def_or_ref(self, ty).map(|t| t.encode())
    }
}

impl ModuleWriter<'_> {
    /// The `ldstr` token for `#US` `offset`, once the heap is known to still
    /// fit the token's 24-bit offset.
    fn user_string_token(&self, offset: u32) -> Result<u32> {
        if self.user_strings.len() > 0x00FF_FFFF {
            return Err(err("#US heap is too large"));
        }
        Ok(0x7000_0000 | offset)
    }
}

impl BodyEncoder for ModuleWriter<'_> {
    fn member_token(&mut self, token: &MemberToken) -> Result<u32> {
        Ok(match token {
            MemberToken::TypeRef(t) => 0x0100_0000 | self.type_refs.add(t),
            MemberToken::TypeDef(t) => 0x0200_0000 | self.type_def_rid(t)?,
            MemberToken::Field(f) => 0x0400_0000 | self.field_rid(f)?,
            MemberToken::Method(m) => 0x0600_0000 | self.method_rid(m)?,
            MemberToken::MemberRef(m) => 0x0A00_0000 | self.member_refs.add(m),
            MemberToken::TypeSpec(t) => 0x1B00_0000 | self.type_specs.add(t),
            MemberToken::MethodSpec(m) => 0x2B00_0000 | self.method_specs.add(m),
        })
    }

    fn user_string(&mut self, value: &str) -> Result<u32> {
        let offset = self.user_strings.add(value)?;
        self.user_string_token(offset)
    }

    fn user_string_utf16(&mut self, units: &[u16]) -> Result<u32> {
        let offset = self.user_strings.add_utf16(units)?;
        self.user_string_token(offset)
    }

    fn method_sig_token(&mut self, sig: &MethodSig) -> Result<u32> {
        let blob = self.sig_blob(|w| w.write_method_sig(sig))?;
        Ok(self.stand_alone_sig(blob))
    }

    fn locals_token(&mut self, locals: &[TypeSig]) -> Result<u32> {
        let blob = self.sig_blob(|w| w.write_local_sig(locals))?;
        Ok(self.stand_alone_sig(blob))
    }
}
