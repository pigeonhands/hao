use pewter::pe::sections::cor20::ImageCor20Header;

use super::{
    loader::{Loader, Tables},
    resolver::{AssemblyLoadResult, AssemblyResolver, PathAssemblyResolver},
};
use crate::{
    dotnet::{entries::*, md::streams::tables_stream::ManifestResourceFlags, metadata::Metadata},
    error::{HaoError, Result},
};

/// A loaded .net module.
///
/// ```no_run
/// # use hao::Module;
/// let module = Module::from_path("Example.Net.dll").unwrap();
///
/// for ty in module.all_types() {
///     for method in &ty.get().methods {
///         println!("{}", method.get().name);
///     }
/// }
/// ```
///
/// Entries reference each other freely, so dropping a `Module` clears every
/// entry it owns to break those cycles. Entries should not outlive their module.
#[derive(Debug, Default)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct Module {
    /// This module's name and identity.
    pub module: Entry<ModuleDef>,
    /// The assembly's name, version and key; `None` for a netmodule.
    pub assembly: Option<Entry<Assembly>>,
    /// Top level types. The first one is the global `<Module>` type.
    pub types: Vec<Entry<TypeDef>>,
    /// Types used from other assemblies and modules.
    pub type_refs: Vec<Entry<TypeRef>>,
    /// Constructed types (generic instances, arrays, pointers) used as tokens.
    pub type_specs: Vec<Entry<TypeSpec>>,
    /// Methods and fields used from other types, by reference.
    pub member_refs: Vec<Entry<MemberRef>>,
    /// Generic method instances.
    pub method_specs: Vec<Entry<MethodSpec>>,
    /// Native libraries (for P/Invoke) and other modules, by name.
    pub module_refs: Vec<Entry<ModuleRef>>,
    /// Assemblies this module references.
    pub assembly_refs: Vec<Entry<AssemblyRef>>,
    /// The other files of a multi-file assembly.
    pub files: Vec<Entry<File>>,
    /// Types the assembly exposes from elsewhere, e.g. type forwarders.
    pub exported_types: Vec<Entry<ExportedType>>,
    /// Embedded and linked resources.
    pub resources: Vec<Entry<ManifestResource>>,
    /// The method run when the assembly is executed (`Main`), if any.
    pub entry_point: Option<Entry<Method>>,
    /// Metadata version string, e.g. `v4.0.30319`.
    pub runtime_version: String,
    /// The PE image this module was loaded from, which writing reuses; empty
    /// for a new module.
    #[cfg_attr(feature = "reflect", facet(skip))]
    pub(crate) image: Vec<u8>,
    /// The image's CLI header, which writing updates.
    #[cfg_attr(feature = "reflect", facet(skip))]
    pub(crate) cor20: ImageCor20Header,
    /// Used when writing a module that wasn't loaded from an image.
    #[cfg_attr(feature = "reflect", facet(skip))]
    pub(crate) kind: super::ModuleKind,
}

/// Options controlling how a module is loaded.
#[derive(Debug, Clone, Copy, Default)]
pub struct ModuleLoadOptions {
    /// Fail to load when a field initializer's size can't be determined (an
    /// external value type in the last `FieldRVA` entry) instead of skipping it.
    ///
    /// Default `false`: such an initializer is skipped (its `initial_value`
    /// stays `None`) so the module still opens. Set `true` to restore the hard
    /// `BadImageFormat` error.
    pub strict_field_rva: bool,
}

impl Module {
    /// Loads a module and resolves its dependencies with a [`PathAssemblyResolver`]
    /// rooted at the module's directory.
    pub fn from_path(path: impl AsRef<std::path::Path>) -> Result<Self> {
        let path = path.as_ref();
        let module = Self::from_path_no_resolve(path)?;
        let dir = path.parent().unwrap_or_else(|| std::path::Path::new("."));
        module.load_dependencies(&mut PathAssemblyResolver::new(dir))?;
        Ok(module)
    }

    /// Loads a module without resolving its dependencies.
    pub fn from_path_no_resolve(path: impl AsRef<std::path::Path>) -> Result<Self> {
        Self::from_path_no_resolve_with_options(path, ModuleLoadOptions::default())
    }

    /// Like [`Module::from_path_no_resolve`] with explicit [`ModuleLoadOptions`].
    pub fn from_path_no_resolve_with_options(
        path: impl AsRef<std::path::Path>,
        options: ModuleLoadOptions,
    ) -> Result<Self> {
        let data = std::fs::read(path.as_ref()).map_err(HaoError::IoError)?;
        Self::from_bytes_with_options(&data, options)
    }

    /// Loads a module from the bytes of a PE image. Dependencies are not resolved.
    pub fn from_bytes(data: &[u8]) -> Result<Self> {
        Self::from_bytes_with_options(data, ModuleLoadOptions::default())
    }

    /// Like [`Module::from_bytes`] with explicit [`ModuleLoadOptions`].
    pub fn from_bytes_with_options(data: &[u8], options: ModuleLoadOptions) -> Result<Self> {
        Self::from_metadata_with_options(&Metadata::parse(data)?, options)
    }

    /// Loads a module from a PE parsed with pewter, instead of re-parsing bytes.
    /// Dependencies are not resolved.
    pub fn from_pe(pe: crate::io::PEFile) -> Result<Self> {
        Self::from_pe_image(crate::io::PEImage::from_pe(pe))
    }

    /// Loads a module from an already-parsed [`PEImage`](crate::io::PEImage).
    /// Dependencies are not resolved.
    pub fn from_pe_image(image: crate::io::PEImage) -> Result<Self> {
        Self::from_metadata(&Metadata::from_image(image)?)
    }

    /// Loads a module from parsed metadata. Dependencies are not resolved.
    pub fn from_metadata(metadata: &Metadata) -> Result<Self> {
        Self::from_metadata_with_options(metadata, ModuleLoadOptions::default())
    }

    /// Like [`Module::from_metadata`] with explicit [`ModuleLoadOptions`].
    pub fn from_metadata_with_options(
        metadata: &Metadata,
        options: ModuleLoadOptions,
    ) -> Result<Self> {
        let Tables {
            module,
            type_refs,
            assembly,
            top_level_types,
            type_specs,
            member_refs,
            method_specs,
            module_refs,
            assembly_refs,
            files,
            exported_types,
            resources,
            entry_point,
            ..
        } = Loader::new_with_options(metadata, options).load()?;

        Ok(Self {
            module: module
                .into_iter()
                .next()
                .ok_or(HaoError::BadImageFormat("No module row"))?,
            assembly: assembly.into_iter().next(),
            types: top_level_types,
            type_refs,
            type_specs,
            member_refs,
            method_specs,
            module_refs,
            assembly_refs,
            files,
            exported_types,
            resources,
            entry_point,
            runtime_version: metadata.version.clone(),
            image: metadata.data.to_vec(),
            cor20: metadata.cor20_header.clone(),
            kind: super::ModuleKind::Dll,
        })
    }

    /// Loads referenced assemblies with `resolver`.
    pub fn load_dependencies(&self, resolver: &mut impl AssemblyResolver) -> Result<()> {
        for asm in &self.assembly_refs {
            if asm.get().resolved.is_some() {
                continue;
            }
            let name = asm.get().name.clone();
            asm.get_mut().resolved = match resolver.load(&name)? {
                AssemblyLoadResult::Ignore => None,
                AssemblyLoadResult::Loaded(module) => Some(module),
            };
        }
        Ok(())
    }

    /// The module's file name, e.g. `Example.dll`.
    pub fn name(&self) -> String {
        self.module.get().name.clone()
    }

    /// All types including nested ones, depth first.
    pub fn all_types(&self) -> Vec<Entry<TypeDef>> {
        self.types.iter().flat_map(|t| t.with_nested()).collect()
    }

    /// Fields of every type, nested ones included.
    pub fn all_fields(&self) -> Vec<Entry<Field>> {
        self.all_types()
            .iter()
            .flat_map(|t| t.get().fields.clone())
            .collect()
    }

    /// Methods of every type, nested ones included.
    pub fn all_methods(&self) -> Vec<Entry<Method>> {
        self.all_types()
            .iter()
            .flat_map(|t| t.get().methods.clone())
            .collect()
    }

    /// Finds a top level type by namespace and name.
    pub fn find_type(&self, namespace: &str, name: &str) -> Option<Entry<TypeDef>> {
        self.types
            .iter()
            .find(|t| t.get().full_name_is((namespace, name)))
            .cloned()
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
        if let Some(ty) = self.find_type(namespace, name) {
            return Some(ty);
        }
        if depth > 16 {
            return None;
        }
        let exported = self
            .exported_types
            .iter()
            .find(|e| e.get().namespace == namespace && e.get().name == name)?;
        match &exported.get().implementation {
            Some(Implementation::AssemblyRef(asm)) => {
                let module = asm.get().resolved.clone()?;
                module.resolve_type_depth(namespace, name, depth + 1)
            }
            _ => None,
        }
    }

    /// Finds a type by its full name, using `/` for nested types (`Ns.Outer/Inner`).
    pub fn find_type_by_full_name(&self, full_name: &str) -> Option<Entry<TypeDef>> {
        let mut parts = full_name.split('/');
        let top = parts.next()?;
        let (namespace, name) = top.rsplit_once('.').unwrap_or(("", top));
        let mut ty = self.find_type(namespace, name)?;
        for nested in parts {
            let next = ty
                .get()
                .nested_types
                .iter()
                .find(|t| t.get().name == nested)
                .cloned()?;
            ty = next;
        }
        Some(ty)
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

    /// The manifest resource named `name`, if any.
    pub fn find_resource(&self, name: &str) -> Option<Entry<ManifestResource>> {
        self.resources
            .iter()
            .find(|r| r.get().name == name)
            .cloned()
    }

    /// The bytes of the embedded resource named `name`, or `None` when there is no
    /// such resource or it is linked (stored in another file/assembly) rather than
    /// embedded.
    pub fn embedded_resource(&self, name: &str) -> Option<Vec<u8>> {
        match &self.find_resource(name)?.get().data {
            ResourceData::Embedded(bytes) => Some(bytes.clone()),
            ResourceData::Linked { .. } => None,
        }
    }

    /// The bytes of the image this module was loaded from.
    pub fn original_image(&self) -> &[u8] {
        &self.image
    }
}

impl Drop for Module {
    fn drop(&mut self) {
        for ty in self.all_types() {
            let (fields, methods, properties, events, generic_params) = {
                let t = ty.get();
                (
                    t.fields.clone(),
                    t.methods.clone(),
                    t.properties.clone(),
                    t.events.clone(),
                    t.generic_params.clone(),
                )
            };
            for m in &methods {
                for p in m.get().params.clone() {
                    p.clear();
                }
                for g in m.get().generic_params.clone() {
                    g.clear();
                }
                m.clear();
            }
            fields.iter().for_each(Entry::clear);
            properties.iter().for_each(Entry::clear);
            events.iter().for_each(Entry::clear);
            generic_params.iter().for_each(Entry::clear);
        }
        for ty in self.all_types() {
            ty.clear();
        }
        self.type_refs.iter().for_each(Entry::clear);
        self.type_specs.iter().for_each(Entry::clear);
        self.member_refs.iter().for_each(Entry::clear);
        self.method_specs.iter().for_each(Entry::clear);
        self.module_refs.iter().for_each(Entry::clear);
        self.assembly_refs.iter().for_each(Entry::clear);
        self.files.iter().for_each(Entry::clear);
        self.exported_types.iter().for_each(Entry::clear);
        self.resources.iter().for_each(Entry::clear);
        self.module.clear();
        if let Some(a) = &self.assembly {
            a.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{ModuleKind, TargetRuntime};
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
        assert!(reloaded.find_type("Rm", "Keep").is_some());
        assert!(reloaded.find_type("Rm", "Drop").is_none());
        let keep = reloaded.find_type("Rm", "Keep").unwrap();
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
}
