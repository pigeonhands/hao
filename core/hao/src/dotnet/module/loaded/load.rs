//! Loading a [`Module`] from a path, bytes or parsed metadata, the
//! [`ModuleLoadOptions`] that tune it, and linking its dependencies.

use super::super::{
    loader::{Loader, Tables},
    original_rows::OriginalRows,
    resolver::{AssemblyLoadResult, AssemblyResolver, PathAssemblyResolver},
};
use super::*;
use crate::{
    dotnet::{metadata::Metadata, metadata::MetadataLoadOptions},
    error::{HaoError, Result},
    sync::Shared,
};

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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
#[non_exhaustive]
pub struct ModuleLoadOptions {
    /// Fail to load when a field initializer can't be read instead of
    /// skipping it: its size can't be determined (an external value type in
    /// the last `FieldRVA` entry), its RVA lies outside the image, or it would
    /// bring the module's initializers to more than 16 MiB and four times the file's size.
    ///
    /// Default `false`: such an initializer is skipped (its `initial_value`
    /// stays `None`) so the module still opens. Set `true` to fail instead.
    pub strict_field_rva: bool,
    /// Fail to load when an embedded resource's offset lies outside the
    /// image's resources.
    ///
    /// Default `false`: such a resource is kept with empty data so the module
    /// still opens. Set `true` to fail instead.
    pub strict_resources: bool,
    /// Skip decoding method bodies, leaving every [`Method::body`](crate::dotnet::entries::Method::body)
    /// `None` while all other metadata (types, methods, signatures) is loaded.
    ///
    /// Default `false`: bodies are decoded eagerly. Set `true` to load faster
    /// when only metadata is needed. Bodies still unread when the module is
    /// written are read then, so writing never drops them.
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
            strict_resources: false,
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

    /// Sets [`strict_resources`](Self::strict_resources), returning `self`.
    pub fn with_strict_resources(mut self, strict_resources: bool) -> Self {
        self.strict_resources = strict_resources;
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
        Self::from_vec_with_options(data, options)
    }

    /// Loads a module from an owned PE image, which the module keeps (writing
    /// reuses it) instead of copying it as [`from_bytes`](Self::from_bytes)
    /// does. Dependencies are not resolved.
    ///
    /// ```
    /// use hao::prelude::*;
    /// fn main() -> Result<(), hao::error::HaoError> {
    ///     let bytes = Module::new("Demo", ModuleKind::Dll, TargetRuntime::NetCore(9)).write()?;
    ///     let module = Module::from_vec(bytes)?;
    ///     assert_eq!(module.name(), "Demo.dll");
    ///     Ok(())
    /// }
    /// ```
    pub fn from_vec(data: Vec<u8>) -> Result<Self> {
        Self::from_vec_with_options(data, ModuleLoadOptions::default())
    }

    /// Like [`Module::from_vec`] with explicit [`ModuleLoadOptions`].
    pub fn from_vec_with_options(data: Vec<u8>, options: ModuleLoadOptions) -> Result<Self> {
        let mut module = {
            let metadata = Metadata::parse_with_options(&data, options.metadata)?;
            Self::from_metadata_without_image(&metadata, options)?
        };
        module.image = data;
        Ok(module)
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
        Self::from_pe_with_options(pe, ModuleLoadOptions::default())
    }

    /// Like [`Module::from_pe`] with explicit [`ModuleLoadOptions`].
    ///
    /// ```
    /// use hao::io::PEFile;
    /// use hao::prelude::*;
    ///
    /// fn main() -> Result<(), hao::error::HaoError> {
    ///     let bytes = Module::new("Demo", ModuleKind::Dll, TargetRuntime::NetCore(9)).write()?;
    ///     let pe = PEFile::parse(&bytes).map_err(hao::error::HaoError::PeError)?;
    ///     let options = ModuleLoadOptions::default().with_skip_method_bodies(true);
    ///     let module = Module::from_pe_with_options(pe, options)?;
    ///     assert_eq!(module.name(), "Demo.dll");
    ///     Ok(())
    /// }
    /// ```
    pub fn from_pe_with_options(pe: crate::io::PEFile, options: ModuleLoadOptions) -> Result<Self> {
        Self::from_pe_image_with_options(crate::io::PEImage::from_pe(pe), options)
    }

    /// Loads a module from an already-parsed [`PEImage`](crate::io::PEImage).
    /// Dependencies are not resolved.
    pub fn from_pe_image(image: crate::io::PEImage) -> Result<Self> {
        Self::from_pe_image_with_options(image, ModuleLoadOptions::default())
    }

    /// Like [`Module::from_pe_image`] with explicit [`ModuleLoadOptions`].
    pub fn from_pe_image_with_options(
        image: crate::io::PEImage,
        options: ModuleLoadOptions,
    ) -> Result<Self> {
        Self::from_metadata_with_options(
            &Metadata::from_image_with_options(image, options.metadata)?,
            options,
        )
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
        let mut module = Self::from_metadata_without_image(metadata, options)?;
        module.image = metadata.data.to_vec();
        Ok(module)
    }

    /// [`from_metadata_with_options`](Self::from_metadata_with_options), leaving
    /// [`image`](Self::image) empty for the caller to fill.
    fn from_metadata_without_image(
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
            stand_alone_sig_attributes,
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
            stand_alone_sig_attributes,
            entry_point,
            runtime_version: metadata.version.clone(),
            image: Vec::new(),
            cor20: metadata.cor20_header.clone(),
            dependencies: Dependencies::default(),
            kind: super::super::ModuleKind::of_image(&metadata.pe_image.pe),
            original_rows,
            load_options: options,
            bodies_unread: BodiesUnread::new(options.skip_method_bodies),
            lookup: Default::default(),
        })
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
    ///
    /// [`release_dependencies`](Self::release_dependencies) lets go of them
    /// earlier, and has the next call load everything again.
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

    /// Unlinks this module's assembly references and lets go of the modules
    /// [`load_dependencies`](Self::load_dependencies) kept alive for it, which
    /// are freed unless something else holds them. Every reference is
    /// unresolved again, so the next `load_dependencies` asks its resolver for
    /// each one anew: to pick up a changed file, or another resolver's answer,
    /// without keeping what the last one loaded.
    pub fn release_dependencies(&self) {
        for asm in &self.assembly_refs {
            asm.get_mut().resolved = None;
        }
        crate::sync::write(&self.dependencies.0).clear();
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
            // A copy, so the reference isn't borrowed while the resolver runs.
            let reference = asm.get().clone();
            asm.get_mut().resolved = match resolver.load(&reference)? {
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
}

#[cfg(test)]
mod tests {
    use super::super::super::{ModuleKind, TargetRuntime};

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
}
