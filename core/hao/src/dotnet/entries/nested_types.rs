//! Finding nested types by name.

use super::{Entry, TypeDef};

impl TypeDef {
    /// The type nested directly in this one that is named `name`.
    ///
    /// ```
    /// use hao::prelude::*;
    ///
    /// let mut module = Module::new("Demo", ModuleKind::Dll, TargetRuntime::NetCore(9));
    /// let outer = module.add_type(TypeDef::new(TypeAttributes::Public, "Demo", "Outer", None));
    /// let inner =
    ///     outer.add_nested_type(TypeDef::new(TypeAttributes::NestedPublic, "", "Inner", None));
    ///
    /// assert_eq!(outer.get().find_nested_type("Inner"), Some(inner));
    /// assert_eq!(outer.get().find_nested_type("Missing"), None);
    /// ```
    pub fn find_nested_type(&self, name: &str) -> Option<Entry<TypeDef>> {
        self.nested_types
            .iter()
            .find(|nested| nested.get().name == name)
            .cloned()
    }
}

impl Entry<TypeDef> {
    /// The type reached from this one by following `nested_names`, each
    /// naming a type nested directly in the one before; this type itself for
    /// no names.
    ///
    /// ```
    /// use hao::prelude::*;
    ///
    /// let mut module = Module::new("Demo", ModuleKind::Dll, TargetRuntime::NetCore(9));
    /// let outer = module.add_type(TypeDef::new(TypeAttributes::Public, "Demo", "Outer", None));
    /// let middle =
    ///     outer.add_nested_type(TypeDef::new(TypeAttributes::NestedPublic, "", "Middle", None));
    /// let inner =
    ///     middle.add_nested_type(TypeDef::new(TypeAttributes::NestedPublic, "", "Inner", None));
    ///
    /// assert_eq!(outer.find_nested_type_path(["Middle", "Inner"]), Some(inner));
    /// assert_eq!(outer.find_nested_type_path(["Inner"]), None);
    /// ```
    pub fn find_nested_type_path(
        &self,
        nested_names: impl IntoIterator<Item = impl AsRef<str>>,
    ) -> Option<Entry<TypeDef>> {
        let mut ty = self.clone();
        for name in nested_names {
            let nested = ty.get().find_nested_type(name.as_ref())?;
            ty = nested;
        }
        Some(ty)
    }
}
