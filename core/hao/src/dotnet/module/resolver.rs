//! Finding the assemblies a module references.
//!
//! [`Module::from_path`](crate::Module::from_path) resolves dependencies with a
//! [`PathAssemblyResolver`]; pass your own [`AssemblyResolver`] to
//! [`Module::load_dependencies`] to control where they come from.
//! [`PathAssemblyResolver::find_method`] loads an assembly by name to find one
//! method in it.

use std::{
    fmt::Debug,
    path::{Path, PathBuf},
};

mod method_lookup;

pub use method_lookup::MethodLookupError;

use super::ModuleLoadOptions;
use crate::{
    dotnet::entries::AssemblyRef,
    error::{HaoError, Result},
    sync::Shared,
    Module,
};

/// What an [`AssemblyResolver`] did with a requested assembly.
pub enum AssemblyLoadResult {
    /// Found and loaded it; the reference's `resolved` is set to this module.
    /// [`Module::load_dependencies`] keeps it alive from then on.
    Loaded(Shared<Module>),
    /// Skipped it; the reference stays unresolved and loading carries on.
    Ignore,
}

/// Finds and loads referenced assemblies for [`Module::load_dependencies`].
/// Implement it to load from somewhere other than disk, or to cache modules
/// across loads.
///
/// To resolve a loaded module's own dependencies, call
/// [`Module::link_dependencies`] on it (not `load_dependencies`, which would
/// make dependencies in a cycle own each other) and keep the modules alive
/// until the outer `load_dependencies` returns.
pub trait AssemblyResolver: Debug {
    /// Loads the assembly `reference` names: its simple
    /// [`name`](AssemblyRef::name) (e.g. `System.Runtime`), and the
    /// [`version`](AssemblyRef::version), [`culture`](AssemblyRef::culture) and
    /// [`public_key_or_token`](AssemblyRef::public_key_or_token) a resolver
    /// holding several builds of one assembly binds by. Return an error to
    /// abort loading the dependencies.
    ///
    /// ```
    /// use hao::dotnet::entries::AssemblyRef;
    /// use hao::dotnet::module::resolver::{AssemblyLoadResult, AssemblyResolver};
    /// use hao::prelude::*;
    ///
    /// fn main() -> Result<(), hao::error::HaoError> {
    ///     /// Resolves nothing older than a minimum major version.
    ///     #[derive(Debug)]
    ///     struct AtLeast(u16);
    ///
    ///     impl AssemblyResolver for AtLeast {
    ///         fn load(&mut self, reference: &AssemblyRef) -> hao::error::Result<AssemblyLoadResult> {
    ///             assert!(reference.version.major >= self.0, "{} is too old", reference.name);
    ///             Ok(AssemblyLoadResult::Ignore)
    ///         }
    ///     }
    ///
    ///     let module = Module::new("Demo", ModuleKind::Dll, TargetRuntime::NetCore(9));
    ///     module.load_dependencies(&mut AtLeast(9))?;
    ///     Ok(())
    /// }
    /// ```
    fn load(&mut self, reference: &AssemblyRef) -> Result<AssemblyLoadResult>;
}

/// Resolves assemblies from a list of directories. [`new`](Self::new) searches
/// the module's own directory, then the newest installed `Microsoft.NETCore.App`
/// framework, then the system Mono class libraries.
///
/// Assemblies are found by simple name alone: the first `<name>.dll` or
/// `<name>.exe` on the search paths is taken whatever version the reference
/// asks for.
///
/// Each assembly is loaded once and shared between all references to it,
/// with [`load_options`](Self::load_options): by default without method
/// bodies, since dependencies are mostly consulted for their types and
/// signatures. Call [`Module::load_all_bodies`] or [`Module::load_body`] on
/// one to read its code, or set the options to load it up front.
#[derive(Debug)]
pub struct PathAssemblyResolver {
    /// Directories searched in order for `<name>.dll` then `<name>.exe`.
    pub search_paths: Vec<PathBuf>,
    /// Skip assemblies that can't be found instead of returning an error.
    /// The constructors set it; `Default` leaves it `false`.
    pub ignore_missing: bool,
    /// How each assembly is loaded. Defaults to
    /// [`dependency_load_options`](Self::dependency_load_options), which skips
    /// method bodies.
    pub load_options: ModuleLoadOptions,
    loaded: Vec<(String, Shared<Module>)>,
}

impl Default for PathAssemblyResolver {
    fn default() -> Self {
        Self {
            search_paths: Vec::new(),
            ignore_missing: false,
            load_options: Self::dependency_load_options(),
            loaded: Vec::new(),
        }
    }
}

impl PathAssemblyResolver {
    /// Searches `base_path`, then the newest installed .NET framework, then the
    /// system Mono class libraries. Missing assemblies are skipped.
    pub fn new(base_path: &Path) -> Self {
        let mut search_paths = vec![base_path.to_owned()];
        search_paths.extend(Self::find_framework_dir());
        search_paths.extend(Self::find_mono_dir());
        Self::with_search_paths(search_paths)
    }

    /// Searches only `search_paths`, in order. Missing assemblies are skipped.
    pub fn with_search_paths(search_paths: Vec<PathBuf>) -> Self {
        Self {
            search_paths,
            ignore_missing: true,
            ..Self::default()
        }
    }

    /// The default [`load_options`](Self::load_options): the
    /// [`ModuleLoadOptions`] defaults with
    /// [`skip_method_bodies`](ModuleLoadOptions::skip_method_bodies) set.
    pub fn dependency_load_options() -> ModuleLoadOptions {
        ModuleLoadOptions::default().with_skip_method_bodies(true)
    }

    /// Sets [`load_options`](Self::load_options), returning `self`; e.g.
    /// `ModuleLoadOptions::default()` loads dependencies with their bodies.
    pub fn with_load_options(mut self, load_options: ModuleLoadOptions) -> Self {
        self.load_options = load_options;
        self
    }

    /// Resolver for a Unity or Godot game: the game's assembly folders (see
    /// [`find_game_managed_dirs`](Self::find_game_managed_dirs)), its bundled
    /// Mono class libraries, then the system Mono and .NET installs.
    pub fn for_game(game_dir: &Path) -> Self {
        let mut search_paths: Vec<PathBuf> = Self::find_game_managed_dirs(game_dir);
        search_paths.push(game_dir.to_owned());
        search_paths.push(game_dir.join("MonoBleedingEdge/lib/mono/4.5"));
        search_paths.extend(Self::find_mono_dir());
        search_paths.extend(Self::find_framework_dir());
        search_paths.retain(|p| p.is_dir());
        Self::with_search_paths(search_paths)
    }

    /// A game's assembly folders: Unity's `<Game>_Data/Managed` (Windows,
    /// Linux) or `Contents/Resources/Data/Managed` (macOS), and a Godot .NET
    /// export's `data_<Project>_<platform>_<arch>`.
    ///
    /// ```
    /// use hao::dotnet::module::resolver::PathAssemblyResolver;
    ///
    /// let game = std::env::temp_dir().join(format!("hao-game-dirs-{}", std::process::id()));
    /// let unity = game.join("Game_Data").join("Managed");
    /// let godot = game.join("data_Game_linuxbsd_x86_64");
    /// std::fs::create_dir_all(&unity).unwrap();
    /// std::fs::create_dir_all(&godot).unwrap();
    /// assert_eq!(PathAssemblyResolver::find_game_managed_dirs(&game), [unity, godot]);
    /// std::fs::remove_dir_all(&game).unwrap();
    /// ```
    pub fn find_game_managed_dirs(game_dir: &Path) -> Vec<PathBuf> {
        let mut dirs: Vec<PathBuf> = std::fs::read_dir(game_dir)
            .into_iter()
            .flatten()
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter_map(|p| {
                let name = p.file_name()?.to_str()?;
                if name.ends_with("_Data") {
                    Some(p.join("Managed"))
                } else if name.starts_with("data_") {
                    Some(p)
                } else {
                    None
                }
            })
            .chain([game_dir.join("Contents/Resources/Data/Managed")])
            .filter(|p| p.is_dir())
            .collect();
        dirs.sort();
        dirs
    }

    /// The system Mono `4.5` class library directory.
    pub fn find_mono_dir() -> Option<PathBuf> {
        [
            "/usr/lib/mono/4.5",
            "/usr/local/lib/mono/4.5",
            "/Library/Frameworks/Mono.framework/Versions/Current/lib/mono/4.5",
            r"C:\Program Files\Mono\lib\mono\4.5",
        ]
        .into_iter()
        .map(PathBuf::from)
        .find(|p| p.is_dir())
    }

    /// The newest `shared/Microsoft.NETCore.App/<version>` directory of the
    /// .NET install [`find_dotnet_root`] finds.
    pub fn find_framework_dir() -> Option<PathBuf> {
        let framework = find_dotnet_root()?
            .join("shared")
            .join("Microsoft.NETCore.App");
        std::fs::read_dir(framework)
            .ok()?
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .max_by_key(|p| framework_version_key(p))
    }

    /// The module already loaded for `assembly_name`. Assembly names compare
    /// case-insensitively, as references do.
    fn cached(&self, assembly_name: &str) -> Option<&Shared<Module>> {
        self.loaded
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(assembly_name))
            .map(|(_, module)| module)
    }

    fn find_path_for(&self, assembly_name: &str) -> Option<PathBuf> {
        self.search_paths
            .iter()
            .flat_map(|dir| {
                ["dll", "exe"].map(|ext| dir.join(format!("{}.{}", assembly_name, ext)))
            })
            .find(|p| p.exists())
    }
}

/// The standard .NET install locations, searched after `DOTNET_ROOT`.
const DOTNET_ROOTS: &[&str] = &[
    "/usr/share/dotnet",
    "/usr/lib/dotnet",
    "/usr/local/share/dotnet",
    "/opt/dotnet",
    r"C:\Program Files\dotnet",
];

/// The .NET install to use: `DOTNET_ROOT` if set, else the first standard
/// install location with a `shared/Microsoft.NETCore.App` framework folder.
/// `None` when no .NET runtime is installed.
///
/// ```
/// use hao::dotnet::module::resolver::find_dotnet_root;
///
/// if let Some(root) = find_dotnet_root() {
///     assert!(root.join("shared").join("Microsoft.NETCore.App").is_dir());
/// }
/// ```
pub fn find_dotnet_root() -> Option<PathBuf> {
    std::env::var_os("DOTNET_ROOT")
        .map(PathBuf::from)
        .into_iter()
        .chain(DOTNET_ROOTS.iter().map(PathBuf::from))
        .find(|root| root.join("shared").join("Microsoft.NETCore.App").is_dir())
}

/// The ordering key of a framework directory named by its version, such as
/// `9.0.0` or `9.0.0-rc.1`: the numeric parts, then a release above its
/// pre-releases, then the pre-release identifiers (numeric ones by value).
fn framework_version_key(path: &Path) -> (Vec<u32>, bool, Vec<std::result::Result<u32, String>>) {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    let (numbers, prerelease) = match name.split_once('-') {
        Some((numbers, prerelease)) => (numbers, Some(prerelease)),
        None => (name, None),
    };
    let numbers = numbers
        .split('.')
        .map(|part| part.parse().unwrap_or(0))
        .collect();
    let identifiers = prerelease
        .into_iter()
        .flat_map(|prerelease| prerelease.split('.'))
        .map(|part| part.parse().map_err(|_| part.to_string()))
        .collect();
    (numbers, prerelease.is_none(), identifiers)
}

impl AssemblyResolver for PathAssemblyResolver {
    fn load(&mut self, reference: &AssemblyRef) -> Result<AssemblyLoadResult> {
        let assembly_name = reference.name.as_str();
        if let Some(module) = self.cached(assembly_name) {
            return Ok(AssemblyLoadResult::Loaded(module.clone()));
        }

        match self.find_path_for(assembly_name) {
            Some(path) => {
                let module = Shared::new(Module::from_path_no_resolve_with_options(
                    path,
                    self.load_options,
                )?);
                self.loaded.push((assembly_name.into(), module.clone()));
                module.link_dependencies(self)?;
                Ok(AssemblyLoadResult::Loaded(module))
            }
            None if self.ignore_missing => Ok(AssemblyLoadResult::Ignore),
            None => Err(HaoError::NotFound(format!(
                "Could not resolve assembly {:?}",
                assembly_name
            ))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn framework_versions_order_releases_above_their_prereleases() {
        let key = |name: &str| framework_version_key(Path::new(name));
        assert!(key("9.0.0-rc.1") < key("9.0.0"));
        assert!(key("9.0.0-preview.7") < key("9.0.0-rc.1"));
        assert!(key("9.0.0-rc.2") < key("9.0.0-rc.10"));
        assert!(key("8.0.11") < key("9.0.0-rc.1"));
        assert!(key("9.0.2") < key("10.0.0"));
    }

    #[test]
    fn finds_unity_managed_folder() {
        let game = std::env::temp_dir().join(format!("hao-game-{}", std::process::id()));
        let managed = game.join("MyGame_Data/Managed");
        std::fs::create_dir_all(&managed).unwrap();
        std::fs::write(managed.join("Assembly-CSharp.dll"), b"").unwrap();

        let resolver = PathAssemblyResolver::for_game(&game);
        assert_eq!(resolver.search_paths[0], managed);
        assert_eq!(
            resolver.find_path_for("Assembly-CSharp"),
            Some(managed.join("Assembly-CSharp.dll"))
        );
        std::fs::remove_dir_all(game).unwrap();
    }

    #[test]
    fn cached_assemblies_match_names_case_insensitively() {
        let dir = std::env::temp_dir().join(format!("hao-resolver-case-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let dependency = Module::new(
            "Dep",
            super::super::ModuleKind::Dll,
            super::super::TargetRuntime::NetCore(9),
        );
        std::fs::write(dir.join("Dep.dll"), dependency.write().unwrap()).unwrap();

        let mut resolver = PathAssemblyResolver::with_search_paths(vec![dir.clone()]);
        let AssemblyLoadResult::Loaded(first) = resolver.load(&reference("Dep")).unwrap() else {
            panic!("Dep.dll should load");
        };
        let AssemblyLoadResult::Loaded(second) = resolver.load(&reference("DEP")).unwrap() else {
            panic!("the cached Dep should match DEP");
        };
        assert!(Shared::ptr_eq(&first, &second));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn dependencies_load_without_bodies_unless_asked() {
        use crate::dotnet::{
            entries::{Method, TypeDef},
            il::Emitter,
            md::streams::tables_stream::TypeAttributes,
            signature::{MethodSig, TypeSig},
        };
        let dir = std::env::temp_dir().join(format!("hao-resolver-bodies-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut dependency = Module::new(
            "Dep",
            super::super::ModuleKind::Dll,
            super::super::TargetRuntime::NetCore(9),
        );
        let ty = dependency.add_type(TypeDef::new(TypeAttributes::Public, "Dep", "T", None));
        ty.add_method(
            Method::public_static("M", MethodSig::new_static(TypeSig::VOID, vec![])).with_body(
                Emitter::build(|e| {
                    e.ret();
                }),
            ),
        );
        std::fs::write(dir.join("Dep.dll"), dependency.write().unwrap()).unwrap();
        let has_body = |resolver: &mut PathAssemblyResolver| {
            let AssemblyLoadResult::Loaded(module) = resolver.load(&reference("Dep")).unwrap()
            else {
                panic!("Dep.dll should load");
            };
            let method = module.find_method("Dep.T", "M").unwrap();
            let loaded = method.get().body.is_some();
            loaded
        };

        let mut skipping = PathAssemblyResolver::with_search_paths(vec![dir.clone()]);
        assert!(skipping.load_options.skip_method_bodies);
        assert!(!has_body(&mut skipping));
        let mut loading = PathAssemblyResolver::with_search_paths(vec![dir.clone()])
            .with_load_options(ModuleLoadOptions::default());
        assert!(has_body(&mut loading));
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn reference(name: &str) -> AssemblyRef {
        AssemblyRef {
            name: name.into(),
            ..Default::default()
        }
    }
}
