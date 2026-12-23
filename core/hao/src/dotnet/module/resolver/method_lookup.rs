//! Finding a method by the names of its assembly, type and self:
//! [`PathAssemblyResolver::find_method`].

use std::path::PathBuf;

use thiserror::Error;

use super::{AssemblyLoadResult, AssemblyResolver, PathAssemblyResolver};
use crate::{
    dotnet::{
        entries::{AssemblyRef, Entry, Method, TypeDef},
        module::loaded::namespace_boundaries,
    },
    error::HaoError,
    Module,
};

/// Why [`PathAssemblyResolver::find_method`] found no method. Each case's
/// message names what was looked for.
#[derive(Error, Debug)]
#[non_exhaustive]
pub enum MethodLookupError {
    /// No search path has the assembly.
    #[error("assembly `{assembly}` was not found in {}", folders(.search_paths))]
    AssemblyNotFound {
        /// The assembly's simple name, as given.
        assembly: String,
        /// The folders searched.
        search_paths: Vec<PathBuf>,
    },
    /// The assembly was found, but it, or an assembly it references,
    /// couldn't be loaded.
    #[error("assembly `{assembly}` could not be loaded: {source}")]
    AssemblyNotLoaded {
        /// The assembly's simple name, as given.
        assembly: String,
        /// What went wrong.
        source: HaoError,
    },
    /// The assembly has no such type, and forwards none of that name to
    /// another that was found.
    #[error("type `{type_name}` was not found in assembly `{assembly}`")]
    TypeNotFound {
        /// The assembly searched.
        assembly: String,
        /// The type's full name, as given.
        type_name: String,
    },
    /// The type declares no such method, or none with that many parameters.
    #[error("method `{type_name}::{method}`{} was not found", parameters(*.param_count))]
    MethodNotFound {
        /// The declaring type's full name, as given.
        type_name: String,
        /// The method's name.
        method: String,
        /// How many parameters it was to have, if that was given.
        param_count: Option<usize>,
    },
    /// The type declares several methods that match.
    #[error("method `{type_name}::{method}`{} is ambiguous: it has {overloads} overloads", parameters(*.param_count))]
    AmbiguousOverloads {
        /// The declaring type's full name, as given.
        type_name: String,
        /// The method's name.
        method: String,
        /// How many parameters it was to have, if that was given.
        param_count: Option<usize>,
        /// How many methods match.
        overloads: usize,
    },
}

/// `search_paths` in a sentence.
fn folders(search_paths: &[PathBuf]) -> String {
    if search_paths.is_empty() {
        return "any folder: there are no search paths".to_owned();
    }
    let paths: Vec<String> = search_paths
        .iter()
        .map(|path| path.display().to_string())
        .collect();
    paths.join(", ")
}

/// The parameters asked for, after a method's name.
fn parameters(param_count: Option<usize>) -> String {
    match param_count {
        Some(1) => " with 1 parameter".to_owned(),
        Some(count) => format!(" with {count} parameters"),
        None => String::new(),
    }
}

impl PathAssemblyResolver {
    /// The method named `method` that the type `type_name` of `assembly`
    /// declares, loading the assembly from the
    /// [`search_paths`](Self::search_paths) the first time it is asked for.
    ///
    /// - `assembly` is the simple name, such as `Assembly-CSharp`.
    /// - `type_name` is the full name, such as `Game.Player`; a nested type
    ///   follows its outer type after a `+` or a `/` (`Game.Player+State`).
    ///   A type the assembly forwards to another one is found there.
    /// - `param_count` picks an overload by its number of parameters, not
    ///   counting `this`. With `None`, or when several overloads have that
    ///   many, a method with overloads is an
    ///   [`AmbiguousOverloads`](MethodLookupError::AmbiguousOverloads) error.
    ///
    /// Only the type's own methods are looked at, not those it inherits. An
    /// assembly no search path has is an error whatever
    /// [`ignore_missing`](Self::ignore_missing) says; that setting still
    /// decides about the assemblies it references.
    ///
    /// The resolver owns the assemblies it loaded: keep it for as long as
    /// what the method refers to (its declaring type, the types of its
    /// signature) is used.
    ///
    /// ```
    /// use hao::dotnet::module::resolver::{MethodLookupError, PathAssemblyResolver};
    /// use hao::prelude::*;
    ///
    /// // A game's assembly: `Game.Player` has `Heal(int)`, and `Hit` twice.
    /// let mut module = Module::new("Game", ModuleKind::Dll, TargetRuntime::NetCore(9));
    /// let player = module.add_type(TypeDef::new(TypeAttributes::Public, "Game", "Player", None));
    /// for (name, params) in [
    ///     ("Heal", vec![TypeSig::INT32]),
    ///     ("Hit", vec![]),
    ///     ("Hit", vec![TypeSig::INT32]),
    /// ] {
    ///     let signature = MethodSig::new_static(TypeSig::VOID, params);
    ///     let body = Emitter::build(|e| { e.ret(); });
    ///     player.add_method(Method::public_static(name, signature).with_body(body));
    /// }
    /// let folder = std::env::temp_dir().join(format!("hao-find-method-{}", std::process::id()));
    /// std::fs::create_dir_all(&folder).unwrap();
    /// module.write_to_path(folder.join("Game.dll")).unwrap();
    ///
    /// let mut resolver = PathAssemblyResolver::with_search_paths(vec![folder.clone()]);
    /// let heal = resolver.find_method("Game", "Game.Player", "Heal", None).unwrap();
    /// assert_eq!(heal.get().signature.params, [TypeSig::INT32]);
    ///
    /// let error = resolver.find_method("Game", "Game.Player", "Hit", None).unwrap_err();
    /// assert!(matches!(error, MethodLookupError::AmbiguousOverloads { overloads: 2, .. }));
    /// assert!(resolver.find_method("Game", "Game.Player", "Hit", Some(1)).is_ok());
    ///
    /// let error = resolver.find_method("Game", "Game.Enemy", "Hit", None).unwrap_err();
    /// assert_eq!(error.to_string(), "type `Game.Enemy` was not found in assembly `Game`");
    /// # std::fs::remove_dir_all(folder).unwrap();
    /// ```
    pub fn find_method(
        &mut self,
        assembly: &str,
        type_name: &str,
        method: &str,
        param_count: Option<usize>,
    ) -> Result<Entry<Method>, MethodLookupError> {
        // Looked for first, so that an error of `load` is about an assembly
        // that is there.
        if self.cached(assembly).is_none() && self.find_path_for(assembly).is_none() {
            return Err(self.assembly_not_found(assembly));
        }
        let reference = AssemblyRef {
            name: assembly.to_owned(),
            ..AssemblyRef::default()
        };
        let module = match self.load(&reference) {
            Ok(AssemblyLoadResult::Loaded(module)) => module,
            // Its file was removed since.
            Ok(AssemblyLoadResult::Ignore) => return Err(self.assembly_not_found(assembly)),
            Err(source) => {
                return Err(MethodLookupError::AssemblyNotLoaded {
                    assembly: assembly.to_owned(),
                    source,
                })
            }
        };
        let ty =
            resolve_type(&module, type_name).ok_or_else(|| MethodLookupError::TypeNotFound {
                assembly: assembly.to_owned(),
                type_name: type_name.to_owned(),
            })?;

        let mut matching: Vec<Entry<Method>> = ty
            .get()
            .methods
            .iter()
            .filter(|candidate| {
                let candidate = candidate.get();
                candidate.name == method
                    && param_count.is_none_or(|count| candidate.signature.params.len() == count)
            })
            .cloned()
            .collect();
        match (matching.pop(), matching.len()) {
            (Some(found), 0) => Ok(found),
            (Some(_), others) => Err(MethodLookupError::AmbiguousOverloads {
                type_name: type_name.to_owned(),
                method: method.to_owned(),
                param_count,
                overloads: others + 1,
            }),
            (None, _) => Err(MethodLookupError::MethodNotFound {
                type_name: type_name.to_owned(),
                method: method.to_owned(),
                param_count,
            }),
        }
    }

    fn assembly_not_found(&self, assembly: &str) -> MethodLookupError {
        MethodLookupError::AssemblyNotFound {
            assembly: assembly.to_owned(),
            search_paths: self.search_paths.clone(),
        }
    }
}

/// The type of `module`, or one it forwards, with this full name.
fn resolve_type(module: &Module, type_name: &str) -> Option<Entry<TypeDef>> {
    let mut names = type_name.split(['+', '/']);
    let top_level = names.next()?;
    namespace_boundaries(top_level)
        .find_map(|(namespace, name)| module.resolve_type(namespace, name))?
        .find_nested_type_path(names)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dotnet::{
        entries::{ExportedType, Implementation},
        il::Emitter,
        md::streams::tables_stream::TypeAttributes,
        module::{ModuleKind, TargetRuntime},
        signature::{MethodSig, TypeSig},
    };

    /// A folder of assemblies, removed when dropped.
    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let path =
                std::env::temp_dir().join(format!("hao-method-{name}-{}", std::process::id()));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn write(&self, name: &str, module: &Module) {
            module
                .write_to_path(self.0.join(format!("{name}.dll")))
                .unwrap();
        }

        fn resolver(&self) -> PathAssemblyResolver {
            PathAssemblyResolver::with_search_paths(vec![self.0.clone()])
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn new_module(name: &str) -> Module {
        Module::new(name, ModuleKind::Dll, TargetRuntime::NetCore(9))
    }

    fn method(name: &str, params: usize) -> Method {
        let signature = MethodSig::new_static(TypeSig::VOID, vec![TypeSig::INT32; params]);
        Method::public_static(name, signature).with_body(Emitter::build(|e| {
            e.ret();
        }))
    }

    /// `Lib`, with `Lib.Outer/Middle/Inner` declaring `Run()` and `Run(int)`
    /// twice, and `Lib.Outer` declaring `Run(int, int)`.
    fn library() -> Module {
        let mut module = new_module("Lib");
        let nested = |name| TypeDef::new(TypeAttributes::NestedPublic, "", name, None);
        let outer = module.add_type(TypeDef::new(TypeAttributes::Public, "Lib", "Outer", None));
        outer.add_method(method("Run", 2));
        let inner = outer
            .add_nested_type(nested("Middle"))
            .add_nested_type(nested("Inner"));
        inner.add_method(method("Run", 0));
        inner.add_method(method("Run", 1));
        inner.add_method(
            Method::public_static(
                "Run",
                MethodSig::new_static(TypeSig::VOID, vec![TypeSig::STRING]),
            )
            .with_body(Emitter::build(|e| {
                e.ret();
            })),
        );
        module
    }

    #[test]
    fn nested_types_are_found_by_either_separator() {
        let folder = Folder::new("nested");
        folder.write("Lib", &library());
        let mut resolver = folder.resolver();
        for type_name in ["Lib.Outer+Middle+Inner", "Lib.Outer/Middle/Inner"] {
            let run = resolver
                .find_method("Lib", type_name, "Run", Some(0))
                .unwrap();
            assert!(run.get().signature.params.is_empty());
        }
        let run = resolver
            .find_method("lib", "Lib.Outer", "Run", None)
            .unwrap();
        assert_eq!(run.get().signature.params.len(), 2);
    }

    #[test]
    fn each_failure_says_what_was_looked_for() {
        let folder = Folder::new("failures");
        folder.write("Lib", &library());
        std::fs::write(folder.0.join("Broken.dll"), b"not an assembly").unwrap();
        let mut resolver = folder.resolver();
        let inner = "Lib.Outer+Middle+Inner";
        let mut message = |assembly, type_name, method, param_count| {
            resolver
                .find_method(assembly, type_name, method, param_count)
                .unwrap_err()
                .to_string()
        };

        assert_eq!(
            message("Absent", inner, "Run", None),
            format!("assembly `Absent` was not found in {}", folder.0.display())
        );
        assert!(message("Broken", inner, "Run", None)
            .starts_with("assembly `Broken` could not be loaded: "));
        for type_name in ["Lib.Missing", "Lib.Outer+Inner", "Inner", ""] {
            assert_eq!(
                message("Lib", type_name, "Run", None),
                format!("type `{type_name}` was not found in assembly `Lib`")
            );
        }
        assert_eq!(
            message("Lib", inner, "Walk", None),
            "method `Lib.Outer+Middle+Inner::Walk` was not found"
        );
        assert_eq!(
            message("Lib", inner, "Run", Some(2)),
            "method `Lib.Outer+Middle+Inner::Run` with 2 parameters was not found"
        );
        assert_eq!(
            message("Lib", inner, "Run", None),
            "method `Lib.Outer+Middle+Inner::Run` is ambiguous: it has 3 overloads"
        );
        assert_eq!(
            message("Lib", inner, "Run", Some(1)),
            "method `Lib.Outer+Middle+Inner::Run` with 1 parameter is ambiguous: it has 2 overloads"
        );
        assert_eq!(
            PathAssemblyResolver::default()
                .find_method("Lib", inner, "Run", None)
                .unwrap_err()
                .to_string(),
            "assembly `Lib` was not found in any folder: there are no search paths"
        );
    }

    #[test]
    fn a_missing_assembly_is_not_found_whether_missing_ones_are_ignored() {
        let folder = Folder::new("missing");
        folder.write("Lib", &library());
        for ignore_missing in [true, false] {
            let mut resolver = folder.resolver();
            resolver.ignore_missing = ignore_missing;
            let error = resolver
                .find_method("Absent", "Lib.Outer", "Run", None)
                .unwrap_err();
            assert!(
                matches!(error, MethodLookupError::AssemblyNotFound { .. }),
                "{error}"
            );
            // `Lib` is there, but not the core library it references.
            let found = resolver.find_method("Lib", "Lib.Outer", "Run", None);
            match (ignore_missing, found) {
                (true, Ok(_)) => {}
                (false, Err(MethodLookupError::AssemblyNotLoaded { source, .. })) => {
                    assert!(source.to_string().contains("System.Runtime"), "{source}");
                }
                (_, found) => panic!("{found:?}"),
            }
        }
    }

    #[test]
    fn a_forwarded_type_is_found_where_it_is() {
        let folder = Folder::new("forwarded");
        folder.write("Lib", &library());
        let mut facade = new_module("Facade");
        let lib = facade.add_assembly_ref("Lib");
        facade.exported_types.push(Entry::new(ExportedType {
            flags: TypeAttributes::Forwarder,
            name: "Outer".to_owned(),
            namespace: "Lib".to_owned(),
            implementation: Some(Implementation::AssemblyRef(lib)),
            ..ExportedType::default()
        }));
        folder.write("Facade", &facade);

        let run = folder
            .resolver()
            .find_method("Facade", "Lib.Outer+Middle+Inner", "Run", Some(0));
        assert!(run.is_ok(), "{run:?}");
    }
}
