use super::Module;
use crate::{
    dotnet::md::streams::tables_stream::AssemblyFlags,
    dotnet::{
        entries::*,
        il::MemberToken,
        signature::{FieldSig, MemberRefSig, MethodSig, TypeSig},
    },
    error::{HaoError, Result},
};

/// Rejoins a `(namespace, name)` pair for lookups and error messages. Cold path.
fn display_name(namespace: &str, name: &str) -> String {
    if namespace.is_empty() {
        name.to_string()
    } else {
        format!("{namespace}.{name}")
    }
}

fn not_found(what: String) -> HaoError {
    HaoError::NotFound(what)
}

impl Module {
    /// Finds a method by the full name of its type (`Ns.Type`, `Ns.Outer/Inner`) and its name.
    pub fn find_method(&self, type_full_name: &str, name: &str) -> Option<Entry<Method>> {
        self.find_type_by_full_name(type_full_name)?
            .get()
            .find_method(name)
    }

    /// Finds a field by the full name of its type and its name.
    pub fn find_field(&self, type_full_name: &str, name: &str) -> Option<Entry<Field>> {
        self.find_type_by_full_name(type_full_name)?
            .get()
            .find_field(name)
    }

    /// The existing reference to assembly `name`, compared case-insensitively.
    pub fn find_assembly_ref(&self, name: &str) -> Option<Entry<AssemblyRef>> {
        self.assembly_refs
            .iter()
            .find(|a| a.get().name.eq_ignore_ascii_case(name))
            .cloned()
    }

    /// Adds a reference to an assembly, or returns the existing one.
    ///
    /// The argument is anything implementing [`AssemblyName`]: a plain name
    /// (`"System.Linq"`), a [`WellKnownModule`](crate::dotnet::entries::WellKnownModule)
    /// (which carries the stable public-key token), or either of those paired
    /// with an explicit [`Version`] — e.g. `(WellKnownModule::SystemConsole, version)`
    /// or `("MyLib", version, &token[..])`. A bare name or well-known value uses
    /// version `0.0.0.0`.
    pub fn add_assembly_ref(&mut self, asm: impl AssemblyName) -> Entry<AssemblyRef> {
        let reference = asm.assembly_ref();
        if let Some(existing) = self.find_assembly_ref(&reference.name) {
            return existing;
        }
        let assembly_ref = Entry::new(reference);
        self.assembly_refs.push(assembly_ref.clone());
        assembly_ref
    }

    /// Adds a reference to the assembly `other` was loaded from, e.g. a mod
    /// referencing its loader. Returns the existing reference if there is one.
    pub fn add_reference_to(&mut self, other: &Module) -> Result<Entry<AssemblyRef>> {
        let assembly = other
            .assembly
            .as_ref()
            .ok_or_else(|| not_found(format!("{} has no assembly manifest", other.name())))?
            .get();
        if let Some(existing) = self.find_assembly_ref(&assembly.name) {
            return Ok(existing);
        }
        let flags = if assembly.public_key.is_empty() {
            AssemblyFlags::empty()
        } else {
            AssemblyFlags::PublicKey
        };
        let assembly_ref = Entry::new(AssemblyRef {
            version: assembly.version,
            flags,
            public_key_or_token: assembly.public_key.clone(),
            name: assembly.name.clone(),
            culture: assembly.culture.clone(),
            ..Default::default()
        });
        self.assembly_refs.push(assembly_ref.clone());
        Ok(assembly_ref)
    }

    /// Gets a reference to a type for use in signatures and instructions.
    ///
    /// Uses the type definition if it is in this module, then an existing type
    /// reference, then any loaded dependency that defines the type.
    pub fn import_type(&mut self, ty: impl TypeName) -> Result<TypeDefOrRef> {
        let (namespace, name) = ty.type_name();
        self.import_type_named(&namespace, &name)
    }

    /// The type defined here as `namespace`.`name`, compared exactly (either
    /// may contain dots). A `name` of the form `Outer/Inner` names a nested
    /// type.
    fn find_type_named(&self, namespace: &str, name: &str) -> Option<Entry<TypeDef>> {
        if let Some(def) = self.find_type((namespace, name)) {
            return Some(def);
        }
        let mut parts = name.split('/');
        let mut ty = self.find_type((namespace, parts.next()?))?;
        let mut nested = false;
        for part in parts {
            nested = true;
            let next = ty
                .get()
                .nested_types
                .iter()
                .find(|t| t.get().name == part)
                .cloned()?;
            ty = next;
        }
        nested.then_some(ty)
    }

    /// Non-generic core of [`Module::import_type`]: compiled once, regardless of
    /// how many `TypeName` types call it.
    fn import_type_named(&mut self, namespace: &str, name: &str) -> Result<TypeDefOrRef> {
        let full_name = display_name(namespace, name);
        if let Some(def) = self.find_type_named(namespace, name) {
            return Ok(TypeDefOrRef::TypeDef(def));
        }
        // A nested reference has an empty namespace and could share a
        // top-level name, so only top-level references are reused.
        if let Some(existing) = self.type_refs.iter().find(|t| {
            let t = t.get();
            t.full_name_is((namespace, name))
                && !matches!(t.scope, Some(ResolutionScope::TypeRef(_)))
        }) {
            return Ok(TypeDefOrRef::TypeRef(existing.clone()));
        }
        let assembly = self
            .assembly_refs
            .iter()
            .find(|a| {
                a.get()
                    .resolved_module()
                    .is_some_and(|m| m.resolve_type(namespace, name).is_some())
            })
            .cloned()
            .ok_or_else(|| {
                not_found(format!(
                    "{} is not referenced by this module; use import_type_from",
                    full_name
                ))
            })?;
        Ok(self.add_type_ref(assembly, namespace, name))
    }

    /// Gets a reference to a type in the referenced assembly `assembly`.
    ///
    /// `assembly` is anything implementing [`AssemblyName`]: a plain name
    /// (`"System.Console"`) or a [`WellKnownModule`](crate::dotnet::entries::WellKnownModule).
    /// The assembly must already be referenced (see [`add_assembly_ref`](Self::add_assembly_ref)).
    pub fn import_type_from(
        &mut self,
        assembly: impl AssemblyName,
        ty: impl TypeName,
    ) -> Result<TypeDefOrRef> {
        let (namespace, name) = ty.type_name();
        self.import_type_from_named(&assembly.assembly_ref().name, &namespace, &name)
    }

    /// Non-generic core of [`Module::import_type_from`]. `pub(super)` so the
    /// corlib helpers in `new.rs` can share it.
    pub(super) fn import_type_from_named(
        &mut self,
        assembly: &str,
        namespace: &str,
        name: &str,
    ) -> Result<TypeDefOrRef> {
        if let Some(existing) = self.type_refs.iter().find(|t| {
            let t = t.get();
            t.full_name_is((namespace, name))
                && matches!(&t.scope, Some(ResolutionScope::AssemblyRef(a)) if a.get().name.eq_ignore_ascii_case(assembly))
        }) {
            return Ok(TypeDefOrRef::TypeRef(existing.clone()));
        }
        let assembly = self
            .find_assembly_ref(assembly)
            .ok_or_else(|| not_found(format!("assembly {} is not referenced", assembly)))?;
        Ok(self.add_type_ref(assembly, namespace, name))
    }

    fn add_type_ref(
        &mut self,
        assembly: Entry<AssemblyRef>,
        namespace: &str,
        name: &str,
    ) -> TypeDefOrRef {
        let type_ref = Entry::new(TypeRef::new(
            ResolutionScope::AssemblyRef(assembly),
            namespace,
            name,
        ));
        self.type_refs.push(type_ref.clone());
        TypeDefOrRef::TypeRef(type_ref)
    }

    /// Gets a token for a method, ready to use as a `call` operand.
    ///
    /// ```no_run
    /// # use hao::{Module, dotnet::{il::Instruction, signature::{MethodSig, TypeSig}}};
    /// # let mut module = Module::default();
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
    /// [`Module::import_type_from`] or a generic instance [`TypeSpec`].
    pub fn import_method_on(
        &mut self,
        ty: &TypeDefOrRef,
        name: &str,
        signature: MethodSig,
    ) -> Result<MemberToken> {
        match ty {
            TypeDefOrRef::TypeDef(def) => def
                .get()
                .methods
                .iter()
                .find(|m| m.get().name == name && m.get().signature == signature)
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
    fn add_type_spec(&mut self, signature: TypeSig) -> TypeDefOrRef {
        if let Some(existing) = self
            .type_specs
            .iter()
            .find(|t| t.get().signature == signature)
        {
            return TypeDefOrRef::TypeSpec(existing.clone());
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
        if let Some(existing) = self.method_specs.iter().find(|s| {
            let s = s.get();
            s.method == method && s.instantiation == generic_args
        }) {
            return Ok(MemberToken::MethodSpec(existing.clone()));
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
    /// itself when `ty` is defined here, else a field `MemberRef` on `ty`.
    pub fn import_field_on(
        &mut self,
        ty: &TypeDefOrRef,
        name: &str,
        signature: FieldSig,
    ) -> Result<MemberToken> {
        match ty {
            TypeDefOrRef::TypeDef(def) => def
                .get()
                .find_field(name)
                .map(MemberToken::Field)
                .ok_or_else(|| not_found(format!("no {}::{}", ty.full_name(), name))),
            parent => Ok(MemberToken::MemberRef(self.import_member_ref(
                parent.clone(),
                name,
                MemberRefSig::Field(signature),
            ))),
        }
    }

    fn import_member_ref(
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
        if let Some(existing) = self.member_refs.iter().find(|m| {
            let m = m.get();
            m.parent == parent && m.name == name && m.signature == signature
        }) {
            return existing.clone();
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

impl Entry<Method> {
    /// Runs `f` on the method body. Returns `None` if the method has no body.
    ///
    /// The body is taken *out* of the method for the duration of `f`, so the
    /// method entry itself is not borrowed while the callback runs. Passes
    /// routinely resolve metadata inside `f` — for example the signature of a
    /// `call`, which may target *this* method (direct recursion) — and that
    /// resolution calls [`get`](Entry::get) on the method. Holding a
    /// [`get_mut`](Entry::get_mut) across `f` would make such a re-entrant `get`
    /// panic (or, with the `sync` feature, deadlock on the same thread). A
    /// re-entrant `edit_body` on the same method therefore observes no body
    /// (returns `None`) rather than deadlocking.
    pub fn edit_body<R>(
        &self,
        f: impl FnOnce(&mut crate::dotnet::il::MethodBody) -> R,
    ) -> Option<R> {
        let mut body = self.get_mut().body.take()?;
        let r = f(&mut body);
        self.get_mut().body = Some(body);
        Some(r)
    }
}

impl Module {
    /// The type reference to `namespace.name` in `scope`, adding it if this
    /// module has none. `pub(super)` so the well-known import path can build a
    /// nested-type reference (scope = the enclosing type's `TypeRef`).
    pub(super) fn find_or_add_type_ref(
        &mut self,
        scope: ResolutionScope,
        namespace: &str,
        name: &str,
    ) -> Entry<TypeRef> {
        if let Some(existing) = self.type_refs.iter().find(|t| {
            let t = t.get();
            t.full_name_is((namespace, name)) && t.scope.as_ref() == Some(&scope)
        }) {
            return existing.clone();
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

    /// A reference to `field`, which is defined in `source`.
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
        let parent = self.import_foreign_type(&TypeDefOrRef::TypeDef(declaring), source)?;
        let ty = self.import_foreign_signature(&signature.ty, source)?;
        Ok(MemberToken::MemberRef(self.import_member_ref(
            parent,
            &name,
            MemberRefSig::Field(FieldSig { ty }),
        )))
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
                if super::foreign_attribute::qualify_source_type_names(&mut decoded, source) {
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
    use crate::dotnet::entries::Entry;
    use crate::prelude::well_known::SystemType;
    use crate::prelude::*;

    /// `edit_body` must not keep the method borrowed while the callback runs:
    /// passes resolve metadata inside it — e.g. a `call`'s signature, which for a
    /// directly recursive method targets *this* method — and that resolution
    /// `get()`s the method. Holding the borrow across the callback made that
    /// re-entrant `get()` panic (`already mutably borrowed`) or, under `sync`,
    /// deadlock; this is the regression guard for that fix.
    #[test]
    fn edit_body_allows_a_reentrant_get_of_the_same_method() {
        let method = Entry::new(
            Method::public_static("Recurse", MethodSig::new_static(TypeSig::VOID, vec![]))
                .with_body(Emitter::build(|e| {
                    e.ret();
                })),
        );

        // Inside the edit, read the same method's own metadata — exactly what
        // resolving a self-call's signature does.
        let same = method.clone();
        let observed = method.edit_body(|body| {
            let name_len = same.get().name.len();
            body.instructions.len() + name_len
        });

        assert_eq!(observed, Some(1 + "Recurse".len()));
        // The body is put back after the callback.
        assert_eq!(
            method.get().body.as_ref().unwrap().instructions.len(),
            1,
            "edit_body must restore the body it took out"
        );
    }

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
