//! Type reference and signature construction for the generator.

use super::*;

impl<'a> Generator<'a> {
    pub(super) fn assembly_ref(&mut self, module: usize, image: usize) -> Entry<AssemblyRef> {
        let image = &self.metadata.images[image];
        let assembly = &self.metadata.assemblies[image.assembly_index as usize];
        let token = if assembly.public_key_token == [0; 8] {
            Vec::new()
        } else {
            assembly.public_key_token.to_vec()
        };
        self.modules[module].add_assembly_ref((
            self.metadata.string(assembly.name_index),
            version(assembly.version),
            &token[..],
        ))
    }

    /// A reference from `module` to type definition `index`, which must be in
    /// range (`Binary::read` checks the indices in the type table).
    pub(super) fn type_ref(&mut self, module: usize, index: TypeDefinitionIndex) -> TypeDefOrRef {
        if self.type_image[index as usize] == module {
            return TypeDefOrRef::TypeDef(self.types[index as usize].clone());
        }
        if let Some(existing) = self.type_refs[module].get(&index) {
            return TypeDefOrRef::TypeRef(existing.clone());
        }
        let def = &self.metadata.type_definitions[index as usize];
        let name = self.metadata.string(def.name_index).to_owned();
        // `Generator::new` checked that a nested type shares its parent's image,
        // so a parent reference from another module is a `TypeRef` too.
        let parent_ref = match self.metadata.declaring_type_definition(index) {
            Some(parent) => match self.type_ref(module, parent) {
                TypeDefOrRef::TypeRef(r) => Some(r),
                TypeDefOrRef::TypeDef(_) | TypeDefOrRef::TypeSpec(_) => None,
            },
            None => None,
        };
        let scope = match parent_ref {
            Some(r) => ResolutionScope::TypeRef(r),
            None => ResolutionScope::AssemblyRef(
                self.assembly_ref(module, self.type_image[index as usize]),
            ),
        };
        let namespace = if matches!(scope, ResolutionScope::TypeRef(_)) {
            String::new()
        } else {
            self.metadata.string(def.namespace_index).to_owned()
        };
        let type_ref = Entry::new(TypeRef::new(scope, namespace, name));
        self.type_refs[module].insert(index, type_ref.clone());
        TypeDefOrRef::TypeRef(type_ref)
    }

    pub(super) fn generic_number(&self, index: i32) -> u32 {
        self.metadata
            .generic_parameters
            .get(index as usize)
            .map_or(0, |g| g.num as u32)
    }

    pub(super) fn sig(&mut self, module: usize, ty: &Il2CppType) -> TypeSig {
        let sig = match &ty.kind {
            TypeKind::Primitive(p) => TypeSig::Primitive(*p),
            TypeKind::Class(t) => TypeSig::Class(self.type_ref(module, *t)),
            TypeKind::ValueType(t) => TypeSig::ValueType(self.type_ref(module, *t)),
            TypeKind::SzArray(e) => TypeSig::SzArray(Box::new(self.sig(module, e))),
            TypeKind::Array { element, rank } => TypeSig::Array {
                element: Box::new(self.sig(module, element)),
                shape: ArrayShape {
                    rank: (*rank).max(1) as u32,
                    ..Default::default()
                },
            },
            TypeKind::Ptr(e) => TypeSig::Ptr(Box::new(self.sig(module, e))),
            TypeKind::GenericInst { generic, args } => TypeSig::GenericInst {
                generic: Box::new(self.sig(module, generic)),
                args: args.iter().map(|a| self.sig(module, a)).collect(),
            },
            TypeKind::Var(i) => TypeSig::Var(self.generic_number(*i)),
            TypeKind::MVar(i) => TypeSig::MVar(self.generic_number(*i)),
            TypeKind::FnPtr | TypeKind::Unknown(_) => TypeSig::Primitive(PrimitiveType::I),
        };
        if ty.byref {
            TypeSig::ByRef(Box::new(sig))
        } else {
            sig
        }
    }

    pub(super) fn sig_at(&mut self, module: usize, index: i32) -> TypeSig {
        match self.binary.type_at(index).cloned() {
            Some(ty) => self.sig(module, &ty),
            None => TypeSig::OBJECT,
        }
    }

    pub(super) fn type_def_or_ref(&mut self, module: usize, index: i32) -> Option<TypeDefOrRef> {
        let ty = self.binary.type_at(index)?.clone();
        Some(match &ty.kind {
            TypeKind::Class(t) | TypeKind::ValueType(t) => self.type_ref(module, *t),
            TypeKind::Primitive(e) => self.type_ref(module, *self.primitive_types.get(e)?),
            _ => {
                let signature = self.sig(module, &ty);
                TypeDefOrRef::TypeSpec(Entry::new(TypeSpec {
                    signature,
                    custom_attributes: Vec::new(),
                }))
            }
        })
    }

    pub(super) fn generic_params(
        &mut self,
        module: usize,
        container: i32,
    ) -> Vec<Entry<GenericParam>> {
        let params = self
            .metadata
            .generic_container_parameters(container)
            .to_vec();
        params
            .iter()
            .map(|g| {
                let start = g.constraints_start.max(0) as usize;
                let constraints = self
                    .metadata
                    .generic_parameter_constraints
                    .get(start..start + g.constraints_count.max(0) as usize)
                    .unwrap_or(&[])
                    .to_vec()
                    .into_iter()
                    .filter_map(|c| self.type_def_or_ref(module, c))
                    .map(|constraint| GenericParamConstraint {
                        constraint,
                        custom_attributes: Vec::new(),
                    })
                    .collect();
                Entry::new(GenericParam {
                    number: g.num,
                    flags: GenericParamFlags::from_bits_retain(g.flags),
                    name: self.metadata.string(g.name_index).to_owned(),
                    constraints,
                    custom_attributes: Vec::new(),
                })
            })
            .collect()
    }
}
