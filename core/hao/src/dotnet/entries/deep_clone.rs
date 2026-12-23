//! Copying a type together with everything it owns.

use std::collections::HashMap;

use super::{Entry, Method, MethodDefOrRef, TypeDef, WeakEntry};

/// The copy made of each method of a type being copied, by the original's
/// entry key.
type MethodCopies = HashMap<usize, Entry<Method>>;

/// A new entry holding a copy of `entry`'s value.
fn fresh<T: Clone>(entry: &Entry<T>) -> Entry<T> {
    Entry::new(entry.get().clone())
}

impl Entry<TypeDef> {
    /// Makes this type the declaring type of the fields, methods and nested
    /// types it lists, as [`Module::add_type`](crate::Module::add_type) and
    /// [`add_nested_type`](Self::add_nested_type) do for the type they add.
    ///
    /// Call it on a type entry built by hand (its member lists filled
    /// directly, then wrapped with [`Entry::new`]) before the type is used:
    /// a field or method that names no declaring type can't be referenced
    /// from IL or found from its members. Properties and events hold no
    /// reference to their type, so there is nothing to set on them. Only
    /// the listed members change; a nested type's own members are adopted
    /// by calling this on the nested type.
    ///
    /// ```
    /// use hao::prelude::*;
    ///
    /// let mut ty = TypeDef::new(TypeAttributes::Public, "Demo", "Counter", None);
    /// ty.fields.push(Entry::new(Field::public_static(
    ///     "Count",
    ///     FieldSig { ty: TypeSig::INT32 },
    /// )));
    /// let ty = Entry::new(ty);
    /// assert!(ty.get().fields[0].get().declaring_type.upgrade().is_none());
    ///
    /// ty.adopt_members();
    /// assert_eq!(ty.get().fields[0].get().declaring_type.upgrade(), Some(ty.clone()));
    ///
    /// let mut module = Module::new("Demo", ModuleKind::Dll, TargetRuntime::NetCore(9));
    /// module.types.push(ty);
    /// assert!(module.write().is_ok());
    /// ```
    pub fn adopt_members(&self) {
        let weak = self.downgrade();
        let ty = self.get();
        for field in &ty.fields {
            field.get_mut().declaring_type = weak.clone();
        }
        for method in &ty.methods {
            method.get_mut().declaring_type = weak.clone();
        }
        for nested in &ty.nested_types {
            nested.get_mut().declaring_type = weak.clone();
        }
    }
}

impl TypeDef {
    /// A copy of this type that owns copies of everything the type owns:
    /// fields, methods (with their parameters and generic parameters),
    /// properties, events, generic parameters and nested types, all as new
    /// entries. Accessor and override links inside the copy point at the
    /// copied methods.
    ///
    /// A plain [`clone`](Clone::clone) shares those entries with the original,
    /// and a member listed by two types can't be written; this is the copy to
    /// rename and add with [`Module::add_type`](crate::Module::add_type) or
    /// [`Entry::add_nested_type`].
    ///
    /// What the copy *refers to* is unchanged: signatures, method bodies and
    /// attributes still name the original type and its members where they did
    /// before.
    ///
    /// ```
    /// use hao::prelude::*;
    ///
    /// let mut module = Module::new("Demo", ModuleKind::Dll, TargetRuntime::NetCore(9));
    /// let original = module.add_type(TypeDef::new(TypeAttributes::Public, "Demo", "A", None));
    /// original.add_field(Field::public_static("Count", FieldSig { ty: TypeSig::INT32 }));
    ///
    /// let mut copy = original.get().deep_clone();
    /// copy.name = "B".into();
    /// let copy = module.add_type(copy);
    ///
    /// assert_ne!(copy.get().fields[0], original.get().fields[0]);
    /// assert!(module.write().is_ok());
    /// ```
    pub fn deep_clone(&self) -> TypeDef {
        let mut method_copies = MethodCopies::new();
        let mut copy = self.copy_owned(&mut method_copies);
        copy.relink_methods(&method_copies);
        copy
    }

    /// This type with every owned entry replaced by a copy, recording each
    /// method's copy. Nested copies are wired to their own members; the
    /// returned type has no entry yet, so its direct members are wired when it
    /// is added.
    fn copy_owned(&self, method_copies: &mut MethodCopies) -> TypeDef {
        let methods = self
            .methods
            .iter()
            .map(|original| {
                let mut method = original.get().clone();
                method.params = method.params.iter().map(fresh).collect();
                method.generic_params = method.generic_params.iter().map(fresh).collect();
                let copy = Entry::new(method);
                method_copies.insert(original.key(), copy.clone());
                copy
            })
            .collect();
        let nested_types = self
            .nested_types
            .iter()
            .map(|nested| {
                let copy = Entry::new(nested.get().copy_owned(method_copies));
                copy.adopt_members();
                copy
            })
            .collect();
        TypeDef {
            fields: self.fields.iter().map(fresh).collect(),
            methods,
            properties: self.properties.iter().map(fresh).collect(),
            events: self.events.iter().map(fresh).collect(),
            nested_types,
            generic_params: self.generic_params.iter().map(fresh).collect(),
            declaring_type: WeakEntry::new(),
            ..self.clone()
        }
    }

    /// Points the accessor and override links of this copy and its nested
    /// types at the copied methods.
    fn relink_methods(&mut self, method_copies: &MethodCopies) {
        let relink = |method: &mut Entry<Method>| {
            if let Some(copy) = method_copies.get(&method.key()) {
                *method = copy.clone();
            }
        };
        let relink_reference = |method: &mut MethodDefOrRef| match method {
            MethodDefOrRef::Method(method) => relink(method),
            MethodDefOrRef::MemberRef(_) => {}
        };
        for property in &self.properties {
            let mut property = property.get_mut();
            property.getter.iter_mut().for_each(relink);
            property.setter.iter_mut().for_each(relink);
            property.other_methods.iter_mut().for_each(relink);
        }
        for event in &self.events {
            let mut event = event.get_mut();
            event.add.iter_mut().for_each(relink);
            event.remove.iter_mut().for_each(relink);
            event.fire.iter_mut().for_each(relink);
            event.other_methods.iter_mut().for_each(relink);
        }
        for method_impl in &mut self.method_impls {
            relink_reference(&mut method_impl.body);
            relink_reference(&mut method_impl.declaration);
        }
        for nested in &self.nested_types {
            nested.get_mut().relink_methods(method_copies);
        }
    }
}
