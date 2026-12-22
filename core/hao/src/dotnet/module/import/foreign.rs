//! Deep imports from another [`Module`]: its types, signatures, methods, fields
//! and custom attributes, rewritten to resolve in this one.

use super::*;
use crate::{
    dotnet::{
        il::MemberToken,
        signature::{FieldSig, MemberRefSig, MethodSig, TypeSig},
    },
    error::{HaoError, Result},
};

impl Module {
    /// The type reference to `namespace.name` in `scope`, adding it if this
    /// module has none. Visible across `module` so the well-known import path
    /// can build a nested-type reference (scope = the enclosing type's `TypeRef`).
    pub(in crate::dotnet::module) fn find_or_add_type_ref(
        &mut self,
        scope: ResolutionScope,
        namespace: &str,
        name: &str,
    ) -> Entry<TypeRef> {
        let existing = self
            .lookup
            .known_type_ref(&self.type_refs, namespace, name, |t| {
                t.scope.as_ref() == Some(&scope)
            });
        if let Some(existing) = existing {
            return existing;
        }
        let type_ref = Entry::new(TypeRef::new(scope, namespace, name));
        self.type_refs.push(type_ref.clone());
        type_ref
    }

    /// A reference in this module to `ty`, a type defined or referenced in
    /// `source`, reusing an equal reference already here.
    ///
    /// Fails for a type spec (see [`Module::import_foreign_type`], which
    /// imports its signature instead).
    fn import_foreign_type_ref(
        &mut self,
        ty: &TypeDefOrRef,
        source: &Module,
    ) -> Result<Entry<TypeRef>> {
        match ty {
            TypeDefOrRef::TypeDef(def) => self.import_foreign_def(def, source),
            TypeDefOrRef::TypeRef(r) => self.import_foreign_ref(r, source),
            TypeDefOrRef::TypeSpec(_) => Err(HaoError::Import(format!(
                "{}: a type spec isn't a type reference; use import_foreign_type",
                ty.full_name()
            ))),
        }
    }

    /// A reference to `def`, a type `source` defines: from `source`'s
    /// assembly, or through its declaring type when nested.
    fn import_foreign_def(
        &mut self,
        def: &Entry<TypeDef>,
        source: &Module,
    ) -> Result<Entry<TypeRef>> {
        // Reading `source`'s entries while importing is fine: nothing here
        // writes to them.
        let def = def.get();
        let scope = match def.declaring_type.upgrade() {
            Some(declaring) => {
                ResolutionScope::TypeRef(self.import_foreign_def(&declaring, source)?)
            }
            None => ResolutionScope::AssemblyRef(self.add_reference_to(source)?),
        };
        Ok(self.find_or_add_type_ref(scope, &def.namespace, &def.name))
    }

    /// A reference to the type `r` refers to in `source`, with the same scope:
    /// its assembly reference copied here, its declaring type imported the
    /// same way, or `source`'s assembly when `r` is scoped to `source` itself.
    ///
    /// Fails when `r` has no scope, or is scoped to another module of its
    /// assembly (a module ref), which this module can't refer to.
    fn import_foreign_ref(
        &mut self,
        r: &Entry<TypeRef>,
        source: &Module,
    ) -> Result<Entry<TypeRef>> {
        let r = r.get();
        let cant =
            |why: &str| HaoError::Import(format!("{}: {why}", display_name(&r.namespace, &r.name)));
        let scope = match r
            .scope
            .as_ref()
            .ok_or_else(|| cant("it has no resolution scope"))?
        {
            ResolutionScope::AssemblyRef(assembly) => {
                ResolutionScope::AssemblyRef(self.add_assembly_ref(&*assembly.get()))
            }
            ResolutionScope::TypeRef(declaring) => {
                ResolutionScope::TypeRef(self.import_foreign_ref(declaring, source)?)
            }
            ResolutionScope::Module(_) => {
                ResolutionScope::AssemblyRef(self.add_reference_to(source)?)
            }
            ResolutionScope::ModuleRef(_) => {
                return Err(cant("it is scoped to another module of its assembly"));
            }
        };
        Ok(self.find_or_add_type_ref(scope, &r.namespace, &r.name))
    }

    /// Imports a type that belongs to `source` so it can be used in this module.
    ///
    /// A type `source` refers to in this module's own assembly imports as this
    /// module's definition, not as a reference to itself. An equal type spec
    /// already here is reused.
    pub fn import_foreign_type(
        &mut self,
        ty: &TypeDefOrRef,
        source: &Module,
    ) -> Result<TypeDefOrRef> {
        match ty {
            TypeDefOrRef::TypeSpec(spec) => {
                let signature = spec.get().signature.clone();
                let signature = self.import_foreign_signature(&signature, source)?;
                Ok(self.add_type_spec(signature))
            }
            TypeDefOrRef::TypeDef(_) | TypeDefOrRef::TypeRef(_) => {
                if let Some(own) = self.own_definition_of(ty, source)? {
                    return Ok(TypeDefOrRef::TypeDef(own));
                }
                self.import_foreign_type_ref(ty, source)
                    .map(TypeDefOrRef::TypeRef)
            }
        }
    }

    /// When `ty` (a type of `source`) lives in this module's assembly, this
    /// module's definition of it; an error if this module doesn't define it.
    fn own_definition_of(
        &self,
        ty: &TypeDefOrRef,
        source: &Module,
    ) -> Result<Option<Entry<TypeDef>>> {
        let Some(own_assembly) = self.assembly.as_ref().map(|a| a.get().name.clone()) else {
            return Ok(None);
        };
        let Some((assembly, namespace, names)) = foreign_type_home(ty, source) else {
            return Ok(None);
        };
        if !assembly.eq_ignore_ascii_case(&own_assembly) {
            return Ok(None);
        }
        let not_defined = || {
            HaoError::Import(format!(
                "{} refers back to {own_assembly}, which doesn't define it",
                ty.full_name()
            ))
        };
        let mut names = names.iter();
        let top = names.next().ok_or_else(not_defined)?;
        let mut own = self
            .find_type((namespace.as_str(), top.as_str()))
            .ok_or_else(not_defined)?;
        for nested in names {
            let next = own
                .get()
                .nested_types
                .iter()
                .find(|t| t.get().name == *nested)
                .cloned()
                .ok_or_else(not_defined)?;
            own = next;
        }
        Ok(Some(own))
    }

    /// Imports every type in a signature from `source`.
    pub fn import_foreign_signature(&mut self, sig: &TypeSig, source: &Module) -> Result<TypeSig> {
        let boxed =
            |t: &TypeSig, this: &mut Self| this.import_foreign_signature(t, source).map(Box::new);
        Ok(match sig {
            TypeSig::Primitive(p) => TypeSig::Primitive(*p),
            TypeSig::ValueType(t) => TypeSig::ValueType(self.import_foreign_type(t, source)?),
            TypeSig::Class(t) => TypeSig::Class(self.import_foreign_type(t, source)?),
            TypeSig::Ptr(t) => TypeSig::Ptr(boxed(t, self)?),
            TypeSig::ByRef(t) => TypeSig::ByRef(boxed(t, self)?),
            TypeSig::Pinned(t) => TypeSig::Pinned(boxed(t, self)?),
            TypeSig::SzArray(t) => TypeSig::SzArray(boxed(t, self)?),
            TypeSig::Array { element, shape } => TypeSig::Array {
                element: boxed(element, self)?,
                shape: shape.clone(),
            },
            TypeSig::GenericInst { generic, args } => TypeSig::GenericInst {
                generic: boxed(generic, self)?,
                args: args
                    .iter()
                    .map(|a| self.import_foreign_signature(a, source))
                    .collect::<Result<_>>()?,
            },
            TypeSig::Var(i) => TypeSig::Var(*i),
            TypeSig::MVar(i) => TypeSig::MVar(*i),
            TypeSig::FnPtr(m) => {
                TypeSig::FnPtr(Box::new(self.import_foreign_method_sig(m, source)?))
            }
            TypeSig::Modified {
                required,
                modifier,
                ty,
            } => TypeSig::Modified {
                required: *required,
                modifier: self.import_foreign_type(modifier, source)?,
                ty: boxed(ty, self)?,
            },
        })
    }

    /// Imports every type in a method signature from `source` (return, parameters
    /// and varargs).
    pub fn import_foreign_method_sig(
        &mut self,
        sig: &MethodSig,
        source: &Module,
    ) -> Result<MethodSig> {
        Ok(MethodSig {
            ret: self.import_foreign_signature(&sig.ret, source)?,
            params: sig
                .params
                .iter()
                .map(|p| self.import_foreign_signature(p, source))
                .collect::<Result<_>>()?,
            varargs: sig
                .varargs
                .iter()
                .map(|p| self.import_foreign_signature(p, source))
                .collect::<Result<_>>()?,
            ..sig.clone()
        })
    }

    /// A reference to `method`, which is defined in `source`.
    pub fn import_foreign_method(
        &mut self,
        method: &Entry<Method>,
        source: &Module,
    ) -> Result<MemberToken> {
        let (declaring, name, signature) = {
            let m = method.get();
            (
                m.declaring_type.upgrade(),
                m.name.clone(),
                m.signature.clone(),
            )
        };
        let declaring =
            declaring.ok_or_else(|| HaoError::Import(format!("{} has no declaring type", name)))?;
        if !declaring.get().generic_params.is_empty() {
            return Err(HaoError::Import(format!(
                "methods of generic types aren't supported ({})",
                declaring.get().full_name()
            )));
        }
        let parent = self.import_foreign_type(&TypeDefOrRef::TypeDef(declaring), source)?;
        let signature = self.import_foreign_method_sig(&signature, source)?;
        self.import_method_on(&parent, &name, signature)
    }

    /// A reference to `field`, which is defined in `source`; this module's own
    /// field when `source` names a type of this module's assembly.
    pub fn import_foreign_field(
        &mut self,
        field: &Entry<Field>,
        source: &Module,
    ) -> Result<MemberToken> {
        let (declaring, name, signature) = {
            let f = field.get();
            (
                f.declaring_type.upgrade(),
                f.name.clone(),
                f.signature.clone(),
            )
        };
        let declaring =
            declaring.ok_or_else(|| HaoError::Import(format!("{} has no declaring type", name)))?;
        if !declaring.get().generic_params.is_empty() {
            return Err(HaoError::Import(format!(
                "fields of generic types aren't supported ({})",
                declaring.get().full_name()
            )));
        }
        let parent = self.import_foreign_type(&TypeDefOrRef::TypeDef(declaring), source)?;
        let ty = self.import_foreign_signature(&signature.ty, source)?;
        self.import_field_on(&parent, &name, FieldSig { ty })
    }

    /// Deep-imports a custom attribute that belongs to `source` so it can be
    /// applied to an entry of this module, returning a `self`-owned copy.
    ///
    /// The [`constructor`](CustomAttribute::constructor)'s method or member
    /// reference is imported through the `import_foreign_*` family (so its
    /// attribute type and assembly are pulled in). The
    /// [`value`](CustomAttribute::value) blob names types as reflection
    /// type-name strings (II.23.3), and a name without an assembly resolves
    /// against the attribute's own assembly; so the blob is decoded in
    /// `source`, the names of `source`'s own types are qualified with its
    /// assembly, and it is re-encoded (a blob with nothing to qualify is
    /// copied as it is). A blob that doesn't decode in `source`
    /// (e.g. an enum from a dependency that isn't loaded) is copied verbatim.
    ///
    /// Like the rest of the family, this must run before `source` is dropped.
    pub fn import_foreign_custom_attribute(
        &mut self,
        attribute: &CustomAttribute,
        source: &Module,
    ) -> Result<CustomAttribute> {
        let constructor = match &attribute.constructor {
            CustomAttributeCtor::Method(m) => {
                CustomAttributeCtor::try_from(self.import_foreign_method(m, source)?)
                    .map_err(|_| HaoError::Import("attribute constructor is not a method".into()))?
            }
            CustomAttributeCtor::MemberRef(r) => {
                let (parent, name, signature) = {
                    let r = r.get();
                    (r.parent.as_type(), r.name.clone(), r.signature.clone())
                };
                let parent = parent.ok_or_else(|| {
                    HaoError::Import("attribute constructor's parent isn't a type".into())
                })?;
                let parent = self.import_foreign_type(&parent, source)?;
                let signature = match signature {
                    MemberRefSig::Method(sig) => {
                        MemberRefSig::Method(self.import_foreign_method_sig(&sig, source)?)
                    }
                    MemberRefSig::Field(sig) => MemberRefSig::Field(FieldSig {
                        ty: self.import_foreign_signature(&sig.ty, source)?,
                    }),
                };
                CustomAttributeCtor::MemberRef(self.import_member_ref(parent, &name, signature))
            }
        };
        let value = match attribute.decode(source) {
            Ok(mut decoded) => {
                if super::super::foreign_attribute::qualify_source_type_names(&mut decoded, source)
                {
                    decoded.encode()?
                } else {
                    attribute.value.clone()
                }
            }
            Err(_) => attribute.value.clone(),
        };
        Ok(CustomAttribute {
            constructor,
            value,
            decoded: Default::default(),
        })
    }

    /// Deep-imports every attribute carried by `holder` — a type, method, field,
    /// property, event or parameter of `source` — returning `self`-owned copies
    /// ready to attach to an entry of this module. A convenience over
    /// [`import_foreign_custom_attribute`](Self::import_foreign_custom_attribute).
    pub fn copy_attributes_from(
        &mut self,
        holder: &impl HasCustomAttributes,
        source: &Module,
    ) -> Result<Vec<CustomAttribute>> {
        holder
            .custom_attributes()
            .iter()
            .map(|a| self.import_foreign_custom_attribute(a, source))
            .collect()
    }
}

/// Where a type of `source` is defined: its assembly's simple name, the
/// top-level type's namespace, and the names from the top-level type down to
/// it. `None` when that isn't an assembly (a module ref, an exported type, a
/// netmodule without a manifest) or the scope chain is broken.
fn foreign_type_home(ty: &TypeDefOrRef, source: &Module) -> Option<(String, String, Vec<String>)> {
    /// Scope chains this long are forged cycles.
    const MAX_DEPTH: usize = 64;
    let source_assembly = || source.assembly.as_ref().map(|a| a.get().name.clone());
    let mut names = Vec::new();
    match ty {
        TypeDefOrRef::TypeDef(def) => {
            let mut current = def.clone();
            loop {
                let parent = {
                    let t = current.get();
                    names.push(t.name.clone());
                    t.declaring_type.upgrade()
                };
                match parent {
                    Some(parent) if names.len() < MAX_DEPTH => current = parent,
                    Some(_) => return None,
                    None => break,
                }
            }
            let namespace = current.get().namespace.clone();
            names.reverse();
            Some((source_assembly()?, namespace, names))
        }
        TypeDefOrRef::TypeRef(r) => {
            let mut current = r.clone();
            loop {
                let (name, scope) = {
                    let t = current.get();
                    (t.name.clone(), t.scope.clone())
                };
                names.push(name);
                if names.len() > MAX_DEPTH {
                    return None;
                }
                let assembly = match scope? {
                    ResolutionScope::TypeRef(parent) => {
                        current = parent;
                        continue;
                    }
                    ResolutionScope::AssemblyRef(assembly) => assembly.get().name.clone(),
                    ResolutionScope::Module(_) => source_assembly()?,
                    ResolutionScope::ModuleRef(_) => return None,
                };
                let namespace = current.get().namespace.clone();
                names.reverse();
                return Some((assembly, namespace, names));
            }
        }
        TypeDefOrRef::TypeSpec(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use crate::prelude::well_known::SystemType;
    use crate::prelude::*;

    /// Deep-importing an attribute rewrites its constructor into `dest`; a blob
    /// naming no types comes over byte for byte.
    #[test]
    fn import_foreign_custom_attribute_rewrites_ctor_keeps_blob() {
        // Source: an attribute type with a `(string)` ctor, applied to a target.
        let mut source = Module::new("Lib", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let attribute_base = source.corlib_type(SystemType::Attribute).unwrap();
        let attr_ty = source.add_type(TypeDef::new(
            TypeAttributes::Public,
            "Lib",
            "MarkAttribute",
            Some(attribute_base),
        ));
        let ctor = attr_ty.add_method(Method::new_ctor(vec![TypeSig::STRING]));

        let value = CustomAttributeValue {
            fixed: vec!["hello".into()],
            named: vec![],
        };
        let attribute = CustomAttribute::new(CustomAttributeCtor::Method(ctor), &value).unwrap();
        let blob = attribute.value.clone();

        let object = source.corlib_type(SystemType::Object).unwrap();
        let target = source.add_type(TypeDef::new(
            TypeAttributes::Public,
            "Lib",
            "Target",
            Some(object),
        ));
        target.get_mut().custom_attributes.push(attribute);

        // Import into a fresh module while `source` is still alive.
        let mut dest = Module::new("App", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let imported = {
            let holder = target.get();
            dest.copy_attributes_from(&*holder, &source).unwrap()
        };
        assert_eq!(imported.len(), 1);
        let ca = &imported[0];

        // The blob survives verbatim and the ctor resolves inside `dest`.
        assert_eq!(ca.value, blob);
        assert_eq!(ca.type_name(), "Lib.MarkAttribute");
        match &ca.constructor {
            CustomAttributeCtor::MemberRef(r) => {
                assert_eq!(r.get().name, ".ctor");
                assert!(dest.member_refs.iter().any(|m| m.key() == r.key()));
            }
            other => panic!("expected a member ref ctor, got {:?}", other),
        }
        assert!(dest.find_assembly_ref("Lib").is_some());
    }

    /// Type names in an attribute blob resolve against the attribute's own
    /// assembly when unqualified, so importing one qualifies the names of the
    /// source assembly's types; core library names stay as they are.
    #[test]
    fn import_foreign_custom_attribute_qualifies_source_type_names() {
        let mut source = Module::new("Lib", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let attribute_base = source.corlib_type(SystemType::Attribute).unwrap();
        let enum_base = source.corlib_type(SystemType::Enum).unwrap();
        let object = source.corlib_type(SystemType::Object).unwrap();
        let system_type = source.corlib_type(SystemType::Type).unwrap();
        let color = source.add_type(TypeDef::new(
            TypeAttributes::Public | TypeAttributes::Sealed,
            "Lib",
            "Color",
            Some(enum_base),
        ));
        color.add_field(Field::new(
            FieldFlags::Public | FieldFlags::SpecialName | FieldFlags::RTSpecialName,
            "value__",
            FieldSig { ty: TypeSig::INT32 },
        ));
        source.add_type(TypeDef::new(
            TypeAttributes::Public,
            "Lib",
            "Thing",
            Some(object),
        ));
        let mark = source.add_type(TypeDef::new(
            TypeAttributes::Public,
            "Lib",
            "MarkAttribute",
            Some(attribute_base),
        ));
        let ctor = mark.add_method(Method::new_ctor(vec![
            TypeSig::Class(system_type.clone()),
            TypeSig::Class(system_type),
        ]));

        let lib = "Lib, Version=1.0.0.0, Culture=neutral, PublicKeyToken=null";
        let value = CustomAttributeValue::default()
            .arg(CAValue::Type(Some(
                "System.Collections.Generic.List`1[[Lib.Thing]]".into(),
            )))
            .arg(CAValue::Type(Some("System.String".into())))
            .property(
                "Shade",
                CAValue::Enum {
                    type_name: "Lib.Color".into(),
                    value: Box::new(CAValue::I4(2)),
                },
            );
        let attribute = CustomAttribute::new(CustomAttributeCtor::Method(ctor), &value).unwrap();

        let mut dest = Module::new("App", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let imported = dest
            .import_foreign_custom_attribute(&attribute, &source)
            .unwrap();
        // Decoded where the qualified names resolve: in the source assembly.
        let decoded = imported.decode(&source).unwrap();
        assert_eq!(
            decoded.fixed,
            [
                CAValue::Type(Some(format!(
                    "System.Collections.Generic.List`1[[Lib.Thing, {lib}]]"
                ))),
                CAValue::Type(Some("System.String".into())),
            ]
        );
        let shade = &decoded.named[0];
        assert_eq!(
            shade.ty,
            CAType::Enum {
                type_name: format!("Lib.Color, {lib}"),
                underlying: PrimitiveType::I4,
            }
        );
        assert_eq!(
            shade.value,
            CAValue::Enum {
                type_name: format!("Lib.Color, {lib}"),
                value: Box::new(CAValue::I4(2)),
            }
        );
    }
}
