//! Members of other assemblies: an [`ExternalModules`] set in
//! [`Host::external`](crate::Host::external) finds the definition a reference
//! into another assembly names, so the run interprets that method's IL (and
//! reads that type's fields) as it does the module's own.
//!
//! The catalog's models come first: a BCL member the interpreter models keeps
//! its model, and the hook is asked only about members that would otherwise be
//! unmodeled calls. A method with no IL (an internal call, a P/Invoke) is
//! handled as one in the module is.
//!
//! Code found this way runs under the run's rules: the same
//! [`VmLimits`](crate::VmLimits), the same [`Purity`](crate::Purity) (an
//! arguments-only run stops on its static writes, its writes to storage the
//! run was handed and its reads of statics that can change), and the same
//! [`Vm`](crate::Vm), so one that disables `call` and `newobj` has no way
//! into it.

use hao::dotnet::entries::{Entry, Field, Method, TypeDefOrRef};
use hao::dotnet::il::MemberToken;

/// Finds the definitions of members of other assemblies.
pub trait ExternalModules {
    /// The method `reference` names in another assembly, or `None` to leave
    /// the call to the unmodeled-call path.
    fn method(&self, reference: &MemberToken) -> Option<Entry<Method>>;

    /// The field `reference` names in another assembly, or `None`.
    fn field(&self, reference: &MemberToken) -> Option<Entry<Field>>;
}

/// Resolves through the dependencies loaded for the module
/// ([`Module::load_dependencies`](hao::Module::load_dependencies)), by name
/// and signature. Load them with their method bodies for their code to run:
///
/// ```no_run
/// use std::path::Path;
///
/// use hao::dotnet::module::resolver::PathAssemblyResolver;
/// use hao::dotnet::module::ModuleLoadOptions;
/// use hao::Module;
/// use hao_vm::{Host, LoadedDependencies, VmOptions};
///
/// fn load(assembly: &Path, game_dir: &Path) -> hao::error::Result<Module> {
///     let module = Module::from_path_no_resolve(assembly)?;
///     let mut resolver = PathAssemblyResolver::for_game(game_dir)
///         .with_load_options(ModuleLoadOptions::default());
///     module.load_dependencies(&mut resolver)?;
///     Ok(module)
/// }
///
/// let options = VmOptions {
///     host: Host {
///         external: Some(&LoadedDependencies::LIBRARIES),
///         ..Host::default()
///     },
///     ..VmOptions::default()
/// };
/// ```
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LoadedDependencies {
    /// Also resolve members of the base class library, so its own IL runs
    /// for what the catalog doesn't model. Off by default: the interpreter
    /// models the BCL's types as values (a string has no `_firstChar` field
    /// to read) and its IL leans on runtime internals, so it mostly stops
    /// where an unmodeled call would have carried on.
    pub base_class_library: bool,
}

impl LoadedDependencies {
    /// Every loaded dependency but the base class library: a game's engine
    /// and the libraries it ships.
    pub const LIBRARIES: Self = Self {
        base_class_library: false,
    };

    /// Every loaded dependency, the base class library included (see
    /// [`base_class_library`](Self::base_class_library)).
    pub const ALL: Self = Self {
        base_class_library: true,
    };

    fn resolves(&self, reference: &MemberToken) -> bool {
        self.base_class_library || !names_base_class_library(reference)
    }
}

/// Whether the member `reference` names is declared by a type referenced
/// from an assembly of the base class library.
fn names_base_class_library(reference: &MemberToken) -> bool {
    let declaring = match reference.declaring_type() {
        Some(TypeDefOrRef::TypeSpec(spec)) => spec.get().signature.type_def_or_ref().cloned(),
        declaring @ (Some(TypeDefOrRef::TypeDef(_) | TypeDefOrRef::TypeRef(_)) | None) => declaring,
    };
    let Some(TypeDefOrRef::TypeRef(declaring)) = declaring else {
        return false;
    };
    let assembly = declaring.get().assembly();
    assembly.is_some_and(|assembly| assembly.get().is_base_class_library())
}

impl ExternalModules for LoadedDependencies {
    fn method(&self, reference: &MemberToken) -> Option<Entry<Method>> {
        self.resolves(reference)
            .then(|| reference.resolve_external_method())?
    }

    fn field(&self, reference: &MemberToken) -> Option<Entry<Field>> {
        self.resolves(reference)
            .then(|| reference.resolve_external_field())?
    }
}
