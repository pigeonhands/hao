//! Importing method and field references, generic instantiations and method
//! specs into a [`Module`].

use super::*;
use crate::{
    dotnet::{
        il::MemberToken,
        signature::{FieldSig, MemberRefSig, MethodSig, SigComparer, TypeSig},
    },
    error::{HaoError, Result},
};

impl Module {
    /// Gets a token for a method, ready to use as a `call` operand.
    ///
    /// ```no_run
    /// use hao::{Module, dotnet::{il::Instruction, signature::{MethodSig, TypeSig}}};
    /// let mut module = Module::default();
    /// let write_line = module.import_method(
    ///     "System.Console",
    ///     "WriteLine",
    ///     MethodSig::new_static(TypeSig::VOID, vec![TypeSig::STRING]),
    /// ).unwrap();
    /// let call = Instruction::call(write_line);
    /// ```
    pub fn import_method(
        &mut self,
        ty: impl TypeName,
        name: &str,
        signature: MethodSig,
    ) -> Result<MemberToken> {
        let (namespace, type_name) = ty.type_name();
        let ty = self.import_type_named(&namespace, &type_name)?;
        self.import_method_on(&ty, name, signature)
    }

    /// Like [`Module::import_method`] for a type you already have, such as one from
    /// [`Module::import_type_from`] or a generic instance [`TypeSpec`]: the
    /// method itself when `ty` is defined here, else a method `MemberRef` on
    /// `ty`. A definition's methods are matched by name and by what the
    /// signature names (see [`SigComparer`]), so two references to one type
    /// compare equal.
    ///
    /// Fails for a generic type defined here: its members are referenced on an
    /// instance, from [`import_generic_instance`](Self::import_generic_instance)
    /// (inside the type itself, one over its own parameters:
    /// [`TypeSig::Var`]).
    pub fn import_method_on(
        &mut self,
        ty: &TypeDefOrRef,
        name: &str,
        signature: MethodSig,
    ) -> Result<MemberToken> {
        check_not_generic_definition(ty, name)?;
        match ty {
            TypeDefOrRef::TypeDef(def) => def
                .get()
                .methods
                .iter()
                .find(|m| {
                    let m = m.get();
                    m.name == name && SigComparer::new().eq_method_sig(&m.signature, &signature)
                })
                .cloned()
                .map(MemberToken::Method)
                .ok_or_else(|| {
                    not_found(format!(
                        "no {}::{} with that signature",
                        ty.full_name(),
                        name
                    ))
                }),
            parent => Ok(MemberToken::MemberRef(self.import_member_ref(
                parent.clone(),
                name,
                MemberRefSig::Method(signature),
            ))),
        }
    }

    /// A callable reference to the method `name` of `declaring` (a type import's
    /// `TypeSig`), instantiated the way a generic call needs: `type_args`
    /// instantiate the declaring type (a `class`/`valuetype` generic instance,
    /// following `declaring`), and `method_args` the method itself (a
    /// `MethodSpec`). Either may be empty; with both empty this is
    /// [`import_method_on`](Self::import_method_on) on the declaring type.
    pub fn import_instantiated_method(
        &mut self,
        declaring: &TypeSig,
        name: &str,
        signature: MethodSig,
        type_args: &[TypeSig],
        method_args: &[TypeSig],
    ) -> Result<MemberToken> {
        let generic_type = declaring.type_def_or_ref().cloned().ok_or_else(|| {
            HaoError::Import(format!(
                "method {name}: its declaring type is not a class or value type"
            ))
        })?;
        let parent = match declaring {
            _ if type_args.is_empty() => generic_type,
            TypeSig::ValueType(_) => {
                self.import_generic_value_type_instance(generic_type, type_args.to_vec())
            }
            _ => self.import_generic_instance(generic_type, type_args.to_vec()),
        };
        let member = self.import_method_on(&parent, name, signature)?;
        if method_args.is_empty() {
            Ok(member)
        } else {
            self.import_method_spec(member, method_args.to_vec())
        }
    }

    /// A reference to the generic instantiation `generic_type<generic_args..>`,
    /// e.g. `IEnumerable<int>` — added to this module as a `TypeSpec`. `generic_type`
    /// is the open generic type (`IEnumerable`1`, from [`import_type`](Self::import_type)
    /// or [`corlib_type`](Self::corlib_type)); `generic_args` are its type arguments,
    /// in order. This is the parent a call on a member of an instantiated generic
    /// type uses (see [`import_method_on`](Self::import_method_on)).
    ///
    /// Builds a reference type (`class`) instantiation; for a generic struct use
    /// [`import_generic_value_type_instance`](Self::import_generic_value_type_instance).
    pub fn import_generic_instance(
        &mut self,
        generic_type: TypeDefOrRef,
        generic_args: Vec<TypeSig>,
    ) -> TypeDefOrRef {
        self.add_type_spec(TypeSig::generic_class(generic_type, generic_args))
    }

    /// Like [`import_generic_instance`](Self::import_generic_instance), for a
    /// generic struct: `valuetype generic_type<generic_args..>` (e.g.
    /// `List<int>.Enumerator`). A member reference on it must name the struct as
    /// a value type, matching how its locals and parameters are declared.
    pub fn import_generic_value_type_instance(
        &mut self,
        generic_type: TypeDefOrRef,
        generic_args: Vec<TypeSig>,
    ) -> TypeDefOrRef {
        self.add_type_spec(TypeSig::generic_value_type(generic_type, generic_args))
    }

    /// The type spec for `signature`, reusing an equal one already here.
    pub(super) fn add_type_spec(&mut self, signature: TypeSig) -> TypeDefOrRef {
        if let Some(existing) = self.lookup.known_type_spec(&self.type_specs, &signature) {
            return TypeDefOrRef::TypeSpec(existing);
        }
        let spec = Entry::new(TypeSpec {
            signature,
            custom_attributes: Vec::new(),
        });
        self.type_specs.push(spec.clone());
        TypeDefOrRef::TypeSpec(spec)
    }

    /// A generic-method instance `method<generic_args..>` — added as a `MethodSpec`,
    /// the operand a call to a generic method uses. `method` must be a method token
    /// (a [`MemberRef`](MemberToken::MemberRef) or in-module
    /// [`Method`](MemberToken::Method)); `generic_args` are the method's type
    /// arguments, in order. An equal instance already here is reused.
    pub fn import_method_spec(
        &mut self,
        method: MemberToken,
        generic_args: Vec<TypeSig>,
    ) -> Result<MemberToken> {
        let method = match method {
            MemberToken::MemberRef(r) => MethodDefOrRef::MemberRef(r),
            MemberToken::Method(m) => MethodDefOrRef::Method(m),
            _ => {
                return Err(HaoError::Import(
                    "import_method_spec expects a method (MemberRef or Method)".into(),
                ))
            }
        };
        let existing = self
            .lookup
            .known_method_spec(&self.method_specs, &method, &generic_args);
        if let Some(existing) = existing {
            return Ok(MemberToken::MethodSpec(existing));
        }
        let spec = Entry::new(MethodSpec {
            method,
            instantiation: generic_args,
            custom_attributes: Vec::new(),
        });
        self.method_specs.push(spec.clone());
        Ok(MemberToken::MethodSpec(spec))
    }

    /// Gets a token for a field, ready to use as a `ldfld`/`stsfld` operand.
    pub fn import_field(
        &mut self,
        ty: impl TypeName,
        name: &str,
        signature: FieldSig,
    ) -> Result<MemberToken> {
        let (namespace, type_name) = ty.type_name();
        self.import_field_named(&namespace, &type_name, name, signature)
    }

    /// Non-generic core of [`Module::import_field`].
    fn import_field_named(
        &mut self,
        namespace: &str,
        type_name: &str,
        name: &str,
        signature: FieldSig,
    ) -> Result<MemberToken> {
        let ty = self.import_type_named(namespace, type_name)?;
        self.import_field_on(&ty, name, signature)
    }

    /// Like [`Module::import_field`] for a type you already have, such as a
    /// nested type's reference or a generic instance [`TypeSpec`]: the field
    /// itself when `ty` is defined here, else a field `MemberRef` on `ty`. A
    /// definition's fields are matched by name and by the type `signature`
    /// names. Fails for a generic type defined here, as
    /// [`import_method_on`](Self::import_method_on) does.
    pub fn import_field_on(
        &mut self,
        ty: &TypeDefOrRef,
        name: &str,
        signature: FieldSig,
    ) -> Result<MemberToken> {
        check_not_generic_definition(ty, name)?;
        match ty {
            TypeDefOrRef::TypeDef(def) => def
                .get()
                .fields
                .iter()
                .find(|f| {
                    let f = f.get();
                    f.name == name && SigComparer::new().eq_field_sig(&f.signature, &signature)
                })
                .cloned()
                .map(MemberToken::Field)
                .ok_or_else(|| {
                    not_found(format!("no {}::{} with that type", ty.full_name(), name))
                }),
            parent => Ok(MemberToken::MemberRef(self.import_member_ref(
                parent.clone(),
                name,
                MemberRefSig::Field(signature),
            ))),
        }
    }

    pub(super) fn import_member_ref(
        &mut self,
        parent: TypeDefOrRef,
        name: &str,
        signature: MemberRefSig,
    ) -> Entry<MemberRef> {
        let parent = match parent {
            TypeDefOrRef::TypeDef(t) => MemberRefParent::TypeDef(t),
            TypeDefOrRef::TypeRef(t) => MemberRefParent::TypeRef(t),
            TypeDefOrRef::TypeSpec(t) => MemberRefParent::TypeSpec(t),
        };
        let existing = self
            .lookup
            .known_member_ref(&self.member_refs, &parent, name, &signature);
        if let Some(existing) = existing {
            return existing;
        }
        let member_ref = Entry::new(MemberRef {
            parent,
            name: name.into(),
            signature,
            custom_attributes: Vec::new(),
        });
        self.member_refs.push(member_ref.clone());
        member_ref
    }
}

/// Refuses `member` of `ty` when `ty` is a generic type's definition: the
/// member's own token would name no type arguments.
fn check_not_generic_definition(ty: &TypeDefOrRef, member: &str) -> Result<()> {
    match ty {
        TypeDefOrRef::TypeDef(def) if !def.get().generic_params.is_empty() => {
            Err(HaoError::Import(format!(
                "{0} is generic: import {member} on an instance of it (see \
                 `import_generic_instance`)",
                ty.full_name()
            )))
        }
        TypeDefOrRef::TypeDef(_) | TypeDefOrRef::TypeRef(_) | TypeDefOrRef::TypeSpec(_) => Ok(()),
    }
}
