use pewter::pe::sections::cor20::ImageCor20Header;

use super::{lookup_index::LookupIndexes, original_rows::OriginalRows};
use crate::{dotnet::entries::*, sync::Shared};

mod bodies;
mod load;
mod lookup;
pub(crate) use lookup::namespace_boundaries;

pub use load::{ModuleLoadOptions, DEFAULT_MAX_TABLE_ROWS};

/// A loaded .net module.
///
/// ```no_run
/// use hao::Module;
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
    /// Custom attributes on stand-alone signatures (locals and `calli`
    /// signatures), by signature.
    pub stand_alone_sig_attributes: Vec<StandAloneSigAttributes>,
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
    /// Whether loading skipped the method bodies and
    /// [`load_all_bodies`](Self::load_all_bodies) hasn't read them since.
    #[cfg_attr(feature = "reflect", facet(skip))]
    pub(crate) bodies_unread: BodiesUnread,
    /// Name and signature indexes over the lists above, built on first use.
    #[cfg_attr(feature = "reflect", facet(skip))]
    pub(crate) lookup: LookupIndexes,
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

/// Whether a [`Module`]'s method bodies were skipped at load and not all read
/// since.
#[derive(Debug, Default)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), facet(opaque))]
pub(crate) struct BodiesUnread(std::sync::atomic::AtomicBool);

impl BodiesUnread {
    pub(crate) fn new(unread: bool) -> Self {
        Self(unread.into())
    }

    pub(crate) fn get(&self) -> bool {
        self.0.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub(crate) fn set(&self, unread: bool) {
        self.0.store(unread, std::sync::atomic::Ordering::Relaxed)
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
