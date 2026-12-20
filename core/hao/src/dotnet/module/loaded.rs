use pewter::pe::sections::cor20::ImageCor20Header;

use super::{
    loader::{Loader, Tables},
    original_rows::OriginalRows,
    resolver::{AssemblyLoadResult, AssemblyResolver, PathAssemblyResolver},
};
use crate::{
    dotnet::{
        entries::*, md::streams::tables_stream::ManifestResourceFlags, metadata::Metadata,
        metadata::MetadataLoadOptions,
    },
    error::{HaoError, Result},
    sync::Shared,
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
    /// Every module [`load_dependencies`](Self::load_dependencies) loaded,
    /// directly or transitively, kept alive here as assembly references only
    /// hold them weakly.
    #[cfg_attr(feature = "reflect", facet(skip))]
    pub(crate) dependencies: Dependencies,
    /// Used when writing a module that wasn't loaded from an image.
    #[cfg_attr(feature = "reflect", facet(skip))]
    pub(crate) kind: super::ModuleKind,
    /// The entries each image row was loaded as, for re-reading bodies and
    /// attaching a PDB; empty for a new module.
    #[cfg_attr(feature = "reflect", facet(skip))]
    pub(crate) original_rows: OriginalRows,
    /// The options the module was loaded with, reused when re-reading bodies.
    #[cfg_attr(feature = "reflect", facet(skip))]
    pub(crate) load_options: ModuleLoadOptions,
}

/// The modules a [`Module`] owns through
/// [`load_dependencies`](Module::load_dependencies).
#[derive(Default)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), facet(opaque))]
pub(crate) struct Dependencies(crate::sync::Lock<Vec<Shared<Module>>>);

impl std::fmt::Debug for Dependencies {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let count = crate::sync::try_read(&self.0).map(|d| d.len());
        f.debug_tuple("Dependencies").field(&count).finish()
    }
}

/// A lazy depth-first (pre-order) walk of a module's types, nested ones
/// included — the iterator returned by [`Module::iter_types`]. Yields each type
/// before its nested types, matching [`Module::all_types`]. It owns cheap
/// [`Entry`] handles, so it doesn't borrow the module.
#[derive(Debug, Clone, Default)]
pub struct NestedTypes {
    stack: Vec<Entry<TypeDef>>,
    /// Types already yielded, by identity. A valid module's nested-type
    /// relation is a forest, so this never skips anything; a malformed module
    /// can encode a `NestedClass` cycle (type A nested in B, B nested in A),
    /// and skipping an already-seen type is what stops the walk from looping
    /// forever and allocating without bound.
    seen: std::collections::HashSet<Entry<TypeDef>>,
}

impl Iterator for NestedTypes {
    type Item = Entry<TypeDef>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            let ty = self.stack.pop()?;
            if !self.seen.insert(ty.clone()) {
                // Already walked this type: a cycle (or a type claiming more
                // than one enclosing type). Skip it rather than recurse.
                continue;
            }
            // Push nested types reversed so the first stays on top: pre-order.
            let nested = ty.get().nested_types.clone();
            self.stack.extend(nested.into_iter().rev());
            return Some(ty);
        }
    }
}

/// Default ceiling on a single metadata table's row count (see
/// [`ModuleLoadOptions::max_table_rows`]).
///
/// 16,777,216 rows is far above any real assembly — the largest framework
/// tables hold a few hundred thousand rows — yet finite, so a corrupt or
/// hostile row count can't drive an unbounded per-row allocation. Reaching
/// even this many rows legitimately would need a tables stream of tens of
/// megabytes, so the cap combines with the "rows must fit the tables stream"
/// bound to keep allocation proportional to the input.
pub const DEFAULT_MAX_TABLE_ROWS: u32 = 0x0100_0000;

/// Options controlling how a module is loaded.
#[derive(Debug, Clone, Copy)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct ModuleLoadOptions {
    /// Fail to load when a field initializer's size can't be determined (an
    /// external value type in the last `FieldRVA` entry) instead of skipping it.
    ///
    /// Default `false`: such an initializer is skipped (its `initial_value`
    /// stays `None`) so the module still opens. Set `true` to restore the hard
    /// `BadImageFormat` error.
    pub strict_field_rva: bool,
    /// Skip decoding method bodies, leaving every [`Method::body`](crate::dotnet::entries::Method::body)
    /// `None` while all other metadata (types, methods, signatures) is loaded.
    ///
    /// Default `false`: bodies are decoded eagerly. Set `true` to load faster
    /// when only metadata is needed.
    pub skip_method_bodies: bool,
    /// Reject any metadata table that declares more rows than this *before*
    /// allocating per-row storage, so a malformed or hostile row count can't
    /// cause an out-of-memory abort.
    ///
    /// `None` disables the explicit cap; the implicit bound that a table's
    /// rows must fit within the tables stream still applies. Default
    /// [`Some(DEFAULT_MAX_TABLE_ROWS)`](DEFAULT_MAX_TABLE_ROWS) — generous
    /// enough for any real assembly. Lower it when loading untrusted input you
    /// know to be small; raise or clear it for unusually large assemblies.
    pub max_table_rows: Option<u32>,
    /// Options for the metadata-parsing layer (heap tolerance, CLI-header
    /// recovery). Usable on its own via [`Metadata::parse_with_options`].
    pub metadata: MetadataLoadOptions,
}

impl Default for ModuleLoadOptions {
    fn default() -> Self {
        Self {
            strict_field_rva: false,
            skip_method_bodies: false,
            max_table_rows: Some(DEFAULT_MAX_TABLE_ROWS),
            metadata: MetadataLoadOptions::default(),
        }
    }
}

impl ModuleLoadOptions {
    /// Sets [`max_table_rows`](Self::max_table_rows), returning `self`. Pass
    /// `None` to disable the explicit per-table row cap.
    pub fn with_max_table_rows(mut self, max_table_rows: Option<u32>) -> Self {
        self.max_table_rows = max_table_rows;
        self
    }

    /// Replaces the nested [`metadata`](Self::metadata) options, returning `self`.
    pub fn with_metadata_options(mut self, metadata: MetadataLoadOptions) -> Self {
        self.metadata = metadata;
        self
    }

    /// Sets [`MetadataLoadOptions::strict_missing_heaps`], returning `self`.
    pub fn with_strict_missing_heaps(mut self, strict_missing_heaps: bool) -> Self {
        self.metadata.strict_missing_heaps = strict_missing_heaps;
        self
    }

    /// Sets [`MetadataLoadOptions::recover_clr_header`], returning `self`.
    pub fn with_recover_clr_header(mut self, recover_clr_header: bool) -> Self {
        self.metadata.recover_clr_header = recover_clr_header;
        self
    }

    /// Sets [`MetadataLoadOptions::strict_stream_bounds`], returning `self`.
    pub fn with_strict_stream_bounds(mut self, strict_stream_bounds: bool) -> Self {
        self.metadata.strict_stream_bounds = strict_stream_bounds;
        self
    }

    /// Sets [`strict_field_rva`](Self::strict_field_rva), returning `self`.
    pub fn with_strict_field_rva(mut self, strict_field_rva: bool) -> Self {
        self.strict_field_rva = strict_field_rva;
        self
    }

    /// Sets [`skip_method_bodies`](Self::skip_method_bodies), returning `self`.
    pub fn with_skip_method_bodies(mut self, skip_method_bodies: bool) -> Self {
        self.skip_method_bodies = skip_method_bodies;
        self
    }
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
        Self::from_metadata_with_options(
            &Metadata::parse_with_options(data, options.metadata)?,
            options,
        )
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
        let tables = Loader::new_with_options(metadata, options)?.load()?;
        let original_rows = OriginalRows::capture(&tables);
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
        } = tables;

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
            dependencies: Dependencies::default(),
            kind: super::ModuleKind::of_image(&metadata.pe_image.pe),
            original_rows,
            load_options: options,
        })
    }

    /// Reads the IL method body at `rva` from the image this module was loaded
    /// from, resolving tokens against this module's own entries. Returns the
    /// decoded body (owned). Errors if the module was not loaded from an image.
    /// The image is re-parsed with the options the module was loaded with.
    ///
    /// This is the building block behind [`load_body`](Self::load_body) and
    /// [`load_all_bodies`](Self::load_all_bodies); reach for it to decode a body
    /// at a known RVA without storing it on a method.
    pub fn read_body_at_rva(&self, rva: u32) -> Result<crate::dotnet::il::MethodBody> {
        self.read_body_at_rva_with_options(rva, self.load_options)
    }

    /// Like [`read_body_at_rva`](Self::read_body_at_rva) with explicit options
    /// for the re-parse (e.g. a higher [`max_table_rows`](ModuleLoadOptions::max_table_rows)).
    pub fn read_body_at_rva_with_options(
        &self,
        rva: u32,
        options: ModuleLoadOptions,
    ) -> Result<crate::dotnet::il::MethodBody> {
        self.with_body_loader(options, |loader| loader.read_body_at(rva))
    }

    /// Loads every IL method body that is still unread — the natural follow-up
    /// to loading with [`skip_method_bodies`](ModuleLoadOptions::skip_method_bodies).
    /// Bodies already present (including in-memory edits) are left untouched.
    /// Returns how many bodies were filled; a no-op (`Ok(0)`) for a module not
    /// loaded from an image. Only methods still in the module that were loaded
    /// from its image are filled; the image is re-parsed with the options the
    /// module was loaded with.
    pub fn load_all_bodies(&self) -> Result<usize> {
        self.load_all_bodies_with_options(self.load_options)
    }

    /// Like [`load_all_bodies`](Self::load_all_bodies) with explicit options for
    /// the re-parse.
    pub fn load_all_bodies_with_options(&self, options: ModuleLoadOptions) -> Result<usize> {
        if self.image.is_empty() {
            return Ok(0);
        }
        let current_methods = self.iter_methods().map(|m| m.key()).collect();
        self.with_body_loader(options, |loader| loader.reload_missing(&current_methods))
    }

    /// (Re)loads one method's body from the original image, overwriting the
    /// current body. Returns whether a body was set (`false` for an abstract,
    /// extern or runtime method, a method not loaded from this module's image,
    /// or if this module was not loaded from an image). Use it to re-read a body after an edit, or to pull in a single
    /// body skipped by [`skip_method_bodies`](ModuleLoadOptions::skip_method_bodies).
    /// The method is matched to the row it was loaded from, whatever its
    /// [`rid`](Entry::rid) says now, and the image is re-parsed with the options
    /// the module was loaded with.
    pub fn load_body(&self, method: &Entry<Method>) -> Result<bool> {
        self.load_body_with_options(method, self.load_options)
    }

    /// Like [`load_body`](Self::load_body) with explicit options for the re-parse.
    pub fn load_body_with_options(
        &self,
        method: &Entry<Method>,
        options: ModuleLoadOptions,
    ) -> Result<bool> {
        if self.image.is_empty() {
            return Ok(false);
        }
        self.with_body_loader(options, |loader| loader.reload_one(method))
    }

    /// Re-parses this module's image — reusing its retained CLI header, so an
    /// image whose header was recovered still re-parses — and runs `f` against a
    /// loader whose tables hold this module's own entries, so resolved token
    /// operands point back at them. `options` configure the re-parse (heap
    /// tolerance and the table-row cap).
    fn with_body_loader<R>(
        &self,
        options: ModuleLoadOptions,
        f: impl FnOnce(&Loader) -> Result<R>,
    ) -> Result<R> {
        let image = crate::io::PEImage::load_bytes(&self.image)?;
        let metadata = Metadata::from_image_and_cor20(image, self.cor20.clone(), options.metadata)?;
        let loader = Loader::for_body_reload(&metadata, self, options)?;
        f(&loader)
    }

    /// Loads referenced assemblies with `resolver`, and their dependencies in
    /// turn as the resolver links them, and keeps every module reached alive
    /// for as long as this one: assembly references hold their module weakly,
    /// so dependencies referencing each other (`System` and `System.Xml`) are
    /// freed with this module instead of keeping each other alive.
    ///
    /// A module taken out through
    /// [`AssemblyRef::resolved_module`](crate::dotnet::entries::AssemblyRef::resolved_module)
    /// stays alive on its own, but its references to other dependencies
    /// lapse once this module is dropped.
    pub fn load_dependencies(&self, resolver: &mut impl AssemblyResolver) -> Result<()> {
        let mut reached = self.link_dependencies_returning(resolver)?;
        // Walk the weak links the resolver made while loading, keeping each
        // module found.
        let mut index = 0;
        while let Some(module) = reached.get(index).cloned() {
            index += 1;
            for asm in &module.assembly_refs {
                if let Some(dependency) = asm.get().resolved_module() {
                    if !reached.iter().any(|m| Shared::ptr_eq(m, &dependency)) {
                        reached.push(dependency);
                    }
                }
            }
        }
        let mut owned = crate::sync::write(&self.dependencies.0);
        for module in reached {
            if !owned.iter().any(|m| Shared::ptr_eq(m, &module)) {
                owned.push(module);
            }
        }
        Ok(())
    }

    /// Points this module's unresolved assembly references at the modules
    /// `resolver` loads, without keeping them alive — the step an
    /// [`AssemblyResolver`] takes for a dependency's own dependencies while
    /// [`load_dependencies`](Self::load_dependencies) runs. The resolver must
    /// keep those modules alive until then (e.g. in a cache, as
    /// [`PathAssemblyResolver`] does); `load_dependencies` then takes them over.
    pub fn link_dependencies(&self, resolver: &mut impl AssemblyResolver) -> Result<()> {
        self.link_dependencies_returning(resolver).map(drop)
    }

    /// [`link_dependencies`](Self::link_dependencies), returning the modules
    /// the resolver handed over.
    fn link_dependencies_returning(
        &self,
        resolver: &mut impl AssemblyResolver,
    ) -> Result<Vec<Shared<Module>>> {
        let mut loaded = Vec::new();
        for asm in &self.assembly_refs {
            if let Some(module) = asm.get().resolved_module() {
                loaded.push(module);
                continue;
            }
            let name = asm.get().name.clone();
            asm.get_mut().resolved = match resolver.load(&name)? {
                AssemblyLoadResult::Ignore => None,
                AssemblyLoadResult::Loaded(module) => {
                    let weak = Shared::downgrade(&module);
                    loaded.push(module);
                    Some(weak)
                }
            };
        }
        Ok(loaded)
    }

    /// The module's file name, e.g. `Example.dll`.
    pub fn name(&self) -> String {
        self.module.get().name.clone()
    }

    /// The kind of image this module is (`Dll`/`Console`/`Windows`), which sets
    /// the PE subsystem when written.
    pub fn kind(&self) -> super::ModuleKind {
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
    /// # use hao::prelude::*;
    /// # use hao::prelude::well_known::SystemType;
    /// let module = Module::new("Demo", ModuleKind::Dll, TargetRuntime::NetCore(9));
    /// assert!(module.find_type(("Demo", "Missing")).is_none());
    /// assert!(module.find_type(SystemType::Object).is_none());
    /// ```
    pub fn find_type(
        &self,
        ty: impl crate::dotnet::entries::well_known::TypeName,
    ) -> Option<Entry<TypeDef>> {
        let (namespace, name) = ty.type_name();
        self.types
            .iter()
            .find(|t| t.get().full_name_is((namespace.as_ref(), name.as_ref())))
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
        if let Some(ty) = self.find_type((namespace, name)) {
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
                let parent = parent.get();
                parent
                    .nested_types
                    .iter()
                    .find(|t| t.get().name == type_ref.name)
                    .cloned()
            }
            Some(ResolutionScope::AssemblyRef(_)) => type_ref.resolve(),
            Some(ResolutionScope::ModuleRef(_)) => None,
        }
    }

    /// Finds a type by its full name, using `/` for nested types (`Ns.Outer/Inner`).
    pub fn find_type_by_full_name(&self, full_name: &str) -> Option<Entry<TypeDef>> {
        let mut parts = full_name.split('/');
        let top = parts.next()?;
        let (namespace, name) = top.rsplit_once('.').unwrap_or(("", top));
        let mut ty = self.find_type((namespace, name))?;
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
        // `original_rows` holds only weak handles, so it needs no clearing: an
        // entry since moved to another module must not be cleared from here.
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
    fn load_options_are_kept_for_reloading_bodies() {
        let module = Module::new("Opts", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let options = super::ModuleLoadOptions::default()
            .with_skip_method_bodies(true)
            .with_max_table_rows(None)
            .with_strict_stream_bounds(true);
        let loaded = Module::from_bytes_with_options(&module.write().unwrap(), options).unwrap();
        assert!(loaded.load_options.skip_method_bodies);
        assert_eq!(loaded.load_options.max_table_rows, None);
        assert!(loaded.load_options.metadata.strict_stream_bounds);
    }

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
