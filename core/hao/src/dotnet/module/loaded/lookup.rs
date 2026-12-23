//! Querying and editing a loaded [`Module`]'s contents: names, type and member
//! iteration, type resolution, and manifest resources.

use super::*;
use crate::dotnet::md::streams::tables_stream::ManifestResourceFlags;

/// Every way to read a top-level type's full name as a namespace and a name:
/// split at the last dot (the usual `Namespace.Name`), then at each earlier
/// one, then no namespace at all, as names may contain dots.
pub(crate) fn namespace_boundaries(full_name: &str) -> impl Iterator<Item = (&str, &str)> {
    full_name
        .rmatch_indices('.')
        .map(|(dot, _)| (&full_name[..dot], &full_name[dot + 1..]))
        .chain([("", full_name)])
}

impl Module {
    /// The module's file name, e.g. `Example.dll`. This copies it;
    /// [`with_name`](Self::with_name) reads it in place.
    pub fn name(&self) -> String {
        self.with_name(str::to_owned)
    }

    /// Runs `read` on the module's file name without copying it, returning
    /// its result.
    ///
    /// ```
    /// use hao::prelude::*;
    ///
    /// let module = Module::new("Demo", ModuleKind::Dll, TargetRuntime::NetCore(9));
    /// assert!(module.with_name(|name| name.ends_with(".dll")));
    /// ```
    pub fn with_name<R>(&self, read: impl FnOnce(&str) -> R) -> R {
        read(&self.module.get().name)
    }

    /// The kind of image this module is (`Dll`/`Console`/`Windows`), which sets
    /// the PE subsystem when written.
    pub fn kind(&self) -> super::super::ModuleKind {
        self.kind
    }

    /// The assembly's simple name: the assembly-definition name if present,
    /// otherwise the module file name with its extension stripped.
    pub fn assembly_name(&self) -> String {
        if let Some(assembly) = &self.assembly {
            return assembly.get().name.clone();
        }
        let name = self.name();
        name.rsplit_once('.')
            .map(|(stem, _)| stem.to_string())
            .unwrap_or(name)
    }

    /// All types including nested ones, depth first, as a lazy iterator — walked
    /// without collecting into a `Vec`, so callers that only need some of them (or
    /// want to iterate repeatedly) don't pay for the whole walk each time. See
    /// [`all_types`](Self::all_types) for the collected form.
    pub fn iter_types(&self) -> NestedTypes {
        NestedTypes {
            stack: self.types.iter().rev().cloned().collect(),
            seen: std::collections::HashSet::new(),
        }
    }

    /// Each nested type's enclosing type as [`iter_types`](Self::iter_types)
    /// walks them, keyed by entry key: the type whose `nested_types` list it was
    /// first reached through. Top-level types (and types first reached as
    /// top-level ones) have no entry. This, not the `declaring_type`
    /// back-reference, is what the writer emits as `NestedClass` rows, so the
    /// written nesting always matches the walked type list.
    pub(crate) fn enclosing_types(&self) -> std::collections::HashMap<usize, Entry<TypeDef>> {
        let mut enclosing = std::collections::HashMap::new();
        let mut seen = std::collections::HashSet::new();
        let mut stack: Vec<(Entry<TypeDef>, Option<Entry<TypeDef>>)> =
            self.types.iter().rev().map(|t| (t.clone(), None)).collect();
        while let Some((ty, parent)) = stack.pop() {
            if !seen.insert(ty.key()) {
                continue;
            }
            let nested = ty.get().nested_types.clone();
            stack.extend(nested.into_iter().rev().map(|n| (n, Some(ty.clone()))));
            if let Some(parent) = parent {
                enclosing.insert(ty.key(), parent);
            }
        }
        enclosing
    }

    /// Fields of every type (nested included), lazily. The collected form is
    /// [`all_fields`](Self::all_fields).
    pub fn iter_fields(&self) -> impl Iterator<Item = Entry<Field>> {
        self.iter_types().flat_map(|t| t.get().fields.clone())
    }

    /// Methods of every type (nested included), lazily. The collected form is
    /// [`all_methods`](Self::all_methods).
    pub fn iter_methods(&self) -> impl Iterator<Item = Entry<Method>> {
        self.iter_types().flat_map(|t| t.get().methods.clone())
    }

    /// All types including nested ones, depth first.
    pub fn all_types(&self) -> Vec<Entry<TypeDef>> {
        self.iter_types().collect()
    }

    /// Fields of every type, nested ones included.
    pub fn all_fields(&self) -> Vec<Entry<Field>> {
        self.iter_fields().collect()
    }

    /// Methods of every type, nested ones included.
    pub fn all_methods(&self) -> Vec<Entry<Method>> {
        self.iter_methods().collect()
    }

    /// Every type (nested included) carrying an attribute of type `attribute`,
    /// e.g. all `[Obsolete]` types. Uses
    /// [`HasCustomAttributes::has_attribute`](crate::dotnet::entries::HasCustomAttributes::has_attribute).
    pub fn types_with_attribute(&self, attribute: impl TypeName) -> Vec<Entry<TypeDef>> {
        let (namespace, name) = attribute.type_name();
        self.iter_types()
            .filter(|t| t.get().has_attribute((namespace.as_ref(), name.as_ref())))
            .collect()
    }

    /// Every method (nested types included) carrying an attribute of type
    /// `attribute`, e.g. all `[Test]` methods.
    pub fn methods_with_attribute(&self, attribute: impl TypeName) -> Vec<Entry<Method>> {
        let (namespace, name) = attribute.type_name();
        self.iter_methods()
            .filter(|m| m.get().has_attribute((namespace.as_ref(), name.as_ref())))
            .collect()
    }

    /// Finds a top level type by name: any [`TypeName`](crate::dotnet::entries::well_known::TypeName)
    /// — a [`WellKnown`](crate::dotnet::entries::well_known::WellKnown) value, a
    /// dotted `"Namespace.Name"` string, or an explicit `(namespace, name)` pair —
    /// so querying mirrors authoring with
    /// [`import_type`](crate::Module::import_type).
    ///
    /// ```
    /// use hao::prelude::*;
    /// use hao::prelude::well_known::SystemType;
    /// let module = Module::new("Demo", ModuleKind::Dll, TargetRuntime::NetCore(9));
    /// assert!(module.find_type(("Demo", "Missing")).is_none());
    /// assert!(module.find_type(SystemType::Object).is_none());
    /// ```
    pub fn find_type(
        &self,
        ty: impl crate::dotnet::entries::well_known::TypeName,
    ) -> Option<Entry<TypeDef>> {
        let (namespace, name) = ty.type_name();
        self.lookup
            .find_type(&self.types, namespace.as_ref(), name.as_ref())
    }

    /// Like [`Module::find_type`], but also follows type forwarders to other loaded assemblies.
    pub fn resolve_type(&self, namespace: &str, name: &str) -> Option<Entry<TypeDef>> {
        self.resolve_type_depth(namespace, name, 0)
    }

    fn resolve_type_depth(
        &self,
        namespace: &str,
        name: &str,
        depth: usize,
    ) -> Option<Entry<TypeDef>> {
        if let Some(ty) = self.find_type((namespace, name)) {
            return Some(ty);
        }
        if depth > 16 {
            return None;
        }
        let exported = self
            .lookup
            .find_exported_type(&self.exported_types, namespace, name)?;
        let exported = exported.get();
        match &exported.implementation {
            Some(Implementation::AssemblyRef(asm)) => {
                let module = asm.get().resolved_module()?;
                module.resolve_type_depth(namespace, name, depth + 1)
            }
            // Another file of this assembly: netmodules are not loaded.
            Some(Implementation::File(_)) => None,
            // A nested exported type isn't a top-level name; a missing
            // implementation is malformed.
            Some(Implementation::ExportedType(_)) | None => None,
        }
    }

    /// The definition a type reference of this module points at. Unlike
    /// [`TypeRef::resolve`], which only sees the reference, this also follows
    /// references scoped to this module itself and ones found through this
    /// module's exported types (no scope). A reference into another module of
    /// this assembly (a module ref) doesn't resolve, as netmodules aren't loaded.
    pub fn resolve_type_ref(&self, type_ref: &TypeRef) -> Option<Entry<TypeDef>> {
        self.resolve_type_ref_depth(type_ref, 0)
    }

    fn resolve_type_ref_depth(&self, type_ref: &TypeRef, depth: usize) -> Option<Entry<TypeDef>> {
        match &type_ref.scope {
            Some(ResolutionScope::Module(_)) | None => {
                self.resolve_type(&type_ref.namespace, &type_ref.name)
            }
            Some(ResolutionScope::TypeRef(parent)) => {
                if depth > 64 {
                    return None;
                }
                let parent = self.resolve_type_ref_depth(&parent.get(), depth + 1)?;
                let nested = parent.get().find_nested_type(&type_ref.name);
                nested
            }
            Some(ResolutionScope::AssemblyRef(_)) => type_ref.resolve(),
            Some(ResolutionScope::ModuleRef(_)) => None,
        }
    }

    /// Finds a type by its full name, using `/` for nested types (`Ns.Outer/Inner`).
    ///
    /// A full name doesn't say where the namespace ends, and type names may
    /// contain dots, so every boundary is tried: the last dot first (the usual
    /// `Namespace.Name`), then earlier ones, then no namespace at all.
    ///
    /// ```
    /// use hao::prelude::*;
    ///
    /// let mut module = Module::new("Demo", ModuleKind::Dll, TargetRuntime::NetCore(9));
    /// let outer = module.add_type(TypeDef::new(TypeAttributes::Public, "Demo", "Outer", None));
    /// let inner =
    ///     outer.add_nested_type(TypeDef::new(TypeAttributes::NestedPublic, "", "Inner", None));
    /// let dotted = module.add_type(TypeDef::new(TypeAttributes::Public, "", "a.b", None));
    ///
    /// assert_eq!(module.find_type_by_full_name("Demo.Outer"), Some(outer));
    /// assert_eq!(module.find_type_by_full_name("Demo.Outer/Inner"), Some(inner));
    /// assert_eq!(module.find_type_by_full_name("a.b"), Some(dotted));
    /// ```
    pub fn find_type_by_full_name(&self, full_name: &str) -> Option<Entry<TypeDef>> {
        let (top_level, nested_names) = match full_name.split_once('/') {
            Some((top_level, nested_names)) => (top_level, Some(nested_names)),
            None => (full_name, None),
        };
        let top_level = namespace_boundaries(top_level)
            .find_map(|namespace_and_name| self.find_type(namespace_and_name))?;
        match nested_names {
            Some(nested_names) => top_level.find_nested_type_path(nested_names.split('/')),
            None => Some(top_level),
        }
    }

    /// The `<Module>` type holding global fields and methods.
    pub fn global_type(&self) -> Option<Entry<TypeDef>> {
        self.types.first().cloned()
    }

    /// Removes a top-level type (the inverse of
    /// [`add_type`](crate::Module::add_type)), returning whether it was present.
    /// Compared by identity. For a nested type use
    /// [`Entry::<TypeDef>::remove_nested_type`] on its declaring type; references
    /// to the removed type elsewhere (type refs, signatures) are left untouched.
    pub fn remove_type(&mut self, ty: &Entry<TypeDef>) -> bool {
        let before = self.types.len();
        self.types.retain(|t| !t.ptr_eq(ty));
        self.types.len() != before
    }

    /// Adds a manifest resource and returns its handle.
    pub fn add_resource(&mut self, resource: ManifestResource) -> Entry<ManifestResource> {
        let resource = Entry::new(resource);
        self.resources.push(resource.clone());
        resource
    }

    /// Adds an embedded resource (its bytes stored in this module's image) and
    /// returns its handle. Read it back with
    /// [`embedded_resource`](Self::embedded_resource).
    pub fn add_embedded_resource(
        &mut self,
        name: impl Into<String>,
        flags: ManifestResourceFlags,
        bytes: Vec<u8>,
    ) -> Entry<ManifestResource> {
        self.add_resource(ManifestResource {
            flags,
            name: name.into(),
            data: ResourceData::Embedded(bytes),
            custom_attributes: Vec::new(),
        })
    }

    /// Removes the manifest resource named `name` (the one
    /// [`find_resource`](Self::find_resource) finds) and returns it, or `None`
    /// when there is none. Embedded or linked, the resource is no longer
    /// written.
    ///
    /// ```
    /// use hao::dotnet::ManifestResourceFlags;
    /// use hao::prelude::*;
    ///
    /// let mut module = Module::new("Demo", ModuleKind::Dll, TargetRuntime::NetCore(9));
    /// module.add_embedded_resource("data.bin", ManifestResourceFlags::Public, vec![1, 2, 3]);
    ///
    /// let removed = module.remove_resource("data.bin").unwrap();
    /// assert_eq!(removed.get().name, "data.bin");
    /// assert!(module.find_resource("data.bin").is_none());
    /// assert!(module.remove_resource("data.bin").is_none());
    /// ```
    pub fn remove_resource(&mut self, name: &str) -> Option<Entry<ManifestResource>> {
        let position = self.resources.iter().position(|r| r.get().name == name)?;
        Some(self.resources.remove(position))
    }

    /// Removes the manifest resource `resource` (the inverse of
    /// [`add_resource`](Self::add_resource)), returning whether it was
    /// present. Compared by identity, so of two resources with one name only
    /// the given one goes.
    pub fn remove_resource_entry(&mut self, resource: &Entry<ManifestResource>) -> bool {
        let before = self.resources.len();
        self.resources.retain(|r| !r.ptr_eq(resource));
        self.resources.len() != before
    }

    /// The manifest resource named `name`, if any.
    pub fn find_resource(&self, name: &str) -> Option<Entry<ManifestResource>> {
        self.resources
            .iter()
            .find(|r| r.get().name == name)
            .cloned()
    }

    /// The bytes of the embedded resource named `name`, or `None` when there is no
    /// such resource or it is linked (stored in another file/assembly) rather than
    /// embedded. This copies them; [`with_embedded_resource`](Self::with_embedded_resource)
    /// reads them in place.
    pub fn embedded_resource(&self, name: &str) -> Option<Vec<u8>> {
        self.with_embedded_resource(name, <[u8]>::to_vec)
    }

    /// Runs `read` on the bytes of the embedded resource named `name` without
    /// copying them, returning its result; `None` when there is no such
    /// resource or it is linked rather than embedded.
    ///
    /// ```
    /// use hao::dotnet::ManifestResourceFlags;
    /// use hao::prelude::*;
    ///
    /// let mut module = Module::new("Demo", ModuleKind::Dll, TargetRuntime::NetCore(9));
    /// module.add_embedded_resource("data.bin", ManifestResourceFlags::Public, vec![1, 2, 3]);
    ///
    /// assert_eq!(module.with_embedded_resource("data.bin", |bytes| bytes.len()), Some(3));
    /// assert_eq!(module.with_embedded_resource("missing", |bytes| bytes.len()), None);
    /// ```
    pub fn with_embedded_resource<R>(
        &self,
        name: &str,
        read: impl FnOnce(&[u8]) -> R,
    ) -> Option<R> {
        match &self.find_resource(name)?.get().data {
            ResourceData::Embedded(bytes) => Some(read(bytes)),
            ResourceData::Linked { .. } => None,
        }
    }

    /// The bytes of the image this module was loaded from.
    pub fn original_image(&self) -> &[u8] {
        &self.image
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::{ModuleKind, TargetRuntime};
    use crate::dotnet::entries::well_known::SystemType;
    use crate::dotnet::entries::{Field, Method, TypeDef};
    use crate::dotnet::il::Emitter;
    use crate::dotnet::md::streams::tables_stream::{
        FieldFlags, ManifestResourceFlags, TypeAttributes,
    };
    use crate::dotnet::signature::{FieldSig, MethodSig, TypeSig};
    use crate::Module;

    #[test]
    fn remove_type_method_and_field_round_trip_and_are_not_written() {
        let mut module = Module::new("Rm", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let object = module.corlib_type(SystemType::Object).unwrap();

        let keep = module.add_type(TypeDef::new(
            TypeAttributes::Public,
            "Rm",
            "Keep",
            Some(object.clone()),
        ));
        let drop_ty = module.add_type(TypeDef::new(
            TypeAttributes::Public,
            "Rm",
            "Drop",
            Some(object.clone()),
        ));

        let kept_field = keep.add_field(Field::new(
            FieldFlags::Public | FieldFlags::Static,
            "Kept",
            FieldSig { ty: TypeSig::INT32 },
        ));
        let removed_field = keep.add_field(Field::new(
            FieldFlags::Public | FieldFlags::Static,
            "Removed",
            FieldSig { ty: TypeSig::INT32 },
        ));
        let removed_method = keep.add_method(
            Method::public_static("Gone", MethodSig::new_static(TypeSig::VOID, vec![])).with_body(
                Emitter::build(|e| {
                    e.ret();
                }),
            ),
        );

        // add-then-remove round-trips: the entries are gone, present ones stay.
        assert!(keep.remove_field(&removed_field));
        assert!(!keep.remove_field(&removed_field)); // second removal is a no-op
        assert!(keep.remove_method(&removed_method));
        assert!(module.remove_type(&drop_ty));
        assert!(!module.remove_type(&drop_ty));

        assert_eq!(keep.get().fields.len(), 1);
        assert!(keep.get().fields[0].ptr_eq(&kept_field));
        assert!(keep.get().methods.is_empty());
        assert!(!module.types.iter().any(|t| t.ptr_eq(&drop_ty)));

        // A written and reloaded module omits them.
        let written = module.write().unwrap();
        let reloaded = Module::from_bytes(&written).unwrap();
        assert!(reloaded.find_type(("Rm", "Keep")).is_some());
        assert!(reloaded.find_type(("Rm", "Drop")).is_none());
        let keep = reloaded.find_type(("Rm", "Keep")).unwrap();
        assert!(keep.get().find_field("Kept").is_some());
        assert!(keep.get().find_field("Removed").is_none());
        assert!(keep.get().find_method("Gone").is_none());
    }

    #[test]
    fn embedded_resource_round_trips_through_a_write() {
        let mut module = Module::new("Res", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let bytes = b"hello resource bytes".to_vec();
        module.add_embedded_resource("greeting.txt", ManifestResourceFlags::Public, bytes.clone());

        // The reader finds it by name; a missing or absent one is `None`.
        assert_eq!(
            module.embedded_resource("greeting.txt"),
            Some(bytes.clone())
        );
        assert_eq!(module.embedded_resource("nope"), None);

        // It survives a write + reload.
        let reloaded = Module::from_bytes(&module.write().unwrap()).unwrap();
        assert_eq!(reloaded.embedded_resource("greeting.txt"), Some(bytes));
        assert!(reloaded.find_resource("greeting.txt").is_some());
    }

    #[test]
    fn a_removed_resource_is_gone_and_not_written() {
        let mut module = Module::new("Res", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let public = ManifestResourceFlags::Public;
        module.add_embedded_resource("keep.txt", public, b"keep".to_vec());
        let by_name = module.add_embedded_resource("by-name.txt", public, b"name".to_vec());
        // Two resources may share a name; identity tells them apart.
        let first = module.add_embedded_resource("twin.txt", public, b"first".to_vec());
        let second = module.add_embedded_resource("twin.txt", public, b"second".to_vec());

        let removed = module.remove_resource("by-name.txt").unwrap();
        assert!(removed.ptr_eq(&by_name));
        assert!(module.remove_resource("by-name.txt").is_none());
        assert!(module.remove_resource("never-there").is_none());

        assert!(module.remove_resource_entry(&second));
        assert!(!module.remove_resource_entry(&second));
        assert!(module.find_resource("twin.txt").unwrap().ptr_eq(&first));
        // By name, the first of a name goes.
        assert!(module.remove_resource("twin.txt").unwrap().ptr_eq(&first));
        assert_eq!(module.resources.len(), 1);

        let reloaded = Module::from_bytes(&module.write().unwrap()).unwrap();
        assert_eq!(reloaded.resources.len(), 1);
        assert_eq!(
            reloaded.embedded_resource("keep.txt"),
            Some(b"keep".to_vec())
        );
        assert!(reloaded.find_resource("by-name.txt").is_none());
        assert!(reloaded.find_resource("twin.txt").is_none());
    }

    #[test]
    fn iterators_match_collected_and_filter_by_attribute() {
        use crate::dotnet::entries::HasCustomAttributes;

        let mut module = Module::new("Q", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let object = module.corlib_type(SystemType::Object).unwrap();
        let obsolete = module
            .corlib_attribute(("System", "ObsoleteAttribute"))
            .unwrap();

        let outer = module.add_type(
            TypeDef::new(TypeAttributes::Public, "Q", "Outer", Some(object.clone()))
                .with_attribute(obsolete.clone()),
        );
        // A nested type, so the walk has depth.
        let inner = outer.add_nested_type(TypeDef::new(
            TypeAttributes::NestedPublic,
            "",
            "Inner",
            Some(object),
        ));
        let void = MethodSig::new_static(TypeSig::VOID, vec![]);
        outer.add_method(
            Method::public_static("Flagged", void.clone()).with_attribute(obsolete.clone()),
        );
        inner.add_method(Method::public_static("Plain", void));

        // The lazy iterators yield exactly what the collected forms do, in order.
        let iter_types: Vec<_> = module.iter_types().collect();
        assert_eq!(iter_types, module.all_types());
        assert!(iter_types.iter().any(|t| t.ptr_eq(&outer)));
        assert!(iter_types.iter().any(|t| t.ptr_eq(&inner)));
        assert_eq!(module.iter_methods().count(), module.all_methods().len());

        // The by-attribute filters pick out only the flagged entries.
        let types = module.types_with_attribute(("System", "ObsoleteAttribute"));
        assert_eq!(types.len(), 1);
        assert!(types[0].ptr_eq(&outer));

        let methods = module.methods_with_attribute(("System", "ObsoleteAttribute"));
        assert_eq!(methods.len(), 1);
        assert_eq!(methods[0].get().name, "Flagged");
    }
}
