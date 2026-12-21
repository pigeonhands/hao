//! Looking up and adding assembly and type references: `find_method`/`find_field`,
//! assembly refs and `import_type*`.

use super::*;
use crate::{dotnet::md::streams::tables_stream::AssemblyFlags, error::Result};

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
        self.find_type_named_with(namespace, name, |module, namespace, name| {
            module.find_type((namespace, name))
        })
    }

    /// [`find_type_named`](Self::find_type_named), finding the top-level type
    /// with `find_top_level`.
    fn find_type_named_with(
        &self,
        namespace: &str,
        name: &str,
        find_top_level: impl Fn(&Self, &str, &str) -> Option<Entry<TypeDef>>,
    ) -> Option<Entry<TypeDef>> {
        if let Some(def) = find_top_level(self, namespace, name) {
            return Some(def);
        }
        let mut parts = name.split('/');
        let mut ty = find_top_level(self, namespace, parts.next()?)?;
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
    pub(super) fn import_type_named(
        &mut self,
        namespace: &str,
        name: &str,
    ) -> Result<TypeDefOrRef> {
        // The index alone answers for types defined here: a type renamed to
        // this name since it was indexed is looked for again before a new
        // reference is added.
        let known = self.find_type_named_with(namespace, name, |module, namespace, name| {
            module.lookup.known_type(&module.types, namespace, name)
        });
        if let Some(def) = known {
            return Ok(TypeDefOrRef::TypeDef(def));
        }
        // A nested reference has an empty namespace and could share a
        // top-level name, so only top-level references are reused.
        let existing = self
            .lookup
            .known_type_ref(&self.type_refs, namespace, name, |t| {
                !matches!(t.scope, Some(ResolutionScope::TypeRef(_)))
            });
        if let Some(existing) = existing {
            return Ok(TypeDefOrRef::TypeRef(existing));
        }
        if let Some(def) = self.find_type_named(namespace, name) {
            return Ok(TypeDefOrRef::TypeDef(def));
        }
        let full_name = display_name(namespace, name);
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

    /// Non-generic core of [`Module::import_type_from`]. Visible across
    /// `module` so the corlib helpers in `new.rs` can share it.
    pub(in crate::dotnet::module) fn import_type_from_named(
        &mut self,
        assembly: &str,
        namespace: &str,
        name: &str,
    ) -> Result<TypeDefOrRef> {
        let existing = self
            .lookup
            .known_type_ref(&self.type_refs, namespace, name, |t| {
                matches!(&t.scope, Some(ResolutionScope::AssemblyRef(a)) if a.get().name.eq_ignore_ascii_case(assembly))
            });
        if let Some(existing) = existing {
            return Ok(TypeDefOrRef::TypeRef(existing));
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
}
