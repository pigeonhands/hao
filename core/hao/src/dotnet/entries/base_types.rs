//! Walking up a type's base types.

use std::collections::HashSet;

use super::{Entry, MemberRef, MemberRefParent, TypeDef, TypeDefOrRef};
use crate::dotnet::signature::TypeSig;

/// The type arguments of `ty` when it is a generic instance (`int` of
/// `Base<int>`); none for any other type.
fn generic_instance_args(ty: &TypeSig) -> Vec<TypeSig> {
    match ty.unmodified() {
        TypeSig::GenericInst { args, .. } => args.clone(),
        TypeSig::Primitive(_)
        | TypeSig::ValueType(_)
        | TypeSig::Class(_)
        | TypeSig::Ptr(_)
        | TypeSig::ByRef(_)
        | TypeSig::Pinned(_)
        | TypeSig::SzArray(_)
        | TypeSig::Array { .. }
        | TypeSig::Var(_)
        | TypeSig::MVar(_)
        | TypeSig::FnPtr(_)
        | TypeSig::Modified { .. } => Vec::new(),
    }
}

/// The base types of a type, nearest first: the iterator
/// [`Entry::<TypeDef>::base_types`] returns.
///
/// Each item is a base type's definition and the type arguments it is
/// instantiated with at that point of the chain. The walk ends at the first
/// base whose definition isn't loaded (often `System.Object`), and at a base
/// already walked, so an `Extends` cycle in malformed metadata ends it too.
#[derive(Debug, Clone)]
pub struct BaseTypes {
    current: Entry<TypeDef>,
    current_type_args: Vec<TypeSig>,
    /// The entry keys of the types walked so far.
    walked: HashSet<usize>,
    finished: bool,
}

impl Iterator for BaseTypes {
    type Item = (Entry<TypeDef>, Vec<TypeSig>);

    fn next(&mut self) -> Option<Self::Item> {
        if self.finished {
            return None;
        }
        self.finished = true;
        let extends = self.current.get().extends.clone()?;
        let base = extends.resolve_definition()?;
        if !self.walked.insert(base.key()) {
            return None;
        }
        let base_type_args = match &extends {
            TypeDefOrRef::TypeSpec(spec) => generic_instance_args(&spec.get().signature)
                .iter()
                .map(|arg| arg.instantiate(&self.current_type_args, &[]))
                .collect(),
            TypeDefOrRef::TypeDef(_) | TypeDefOrRef::TypeRef(_) => Vec::new(),
        };
        self.current = base.clone();
        self.current_type_args = base_type_args.clone();
        self.finished = false;
        Some((base, base_type_args))
    }
}

impl Entry<TypeDef> {
    /// This type's base types, nearest first, each with the type arguments it
    /// is instantiated with: for `class Leaf : Mid<int>` and
    /// `class Mid<T> : Base<T[]>`, `(Mid, [int])` then `(Base, [int[]])`.
    ///
    /// Arguments are given in terms of this type's own generic parameters
    /// (`!0`, ...); use [`base_types_of_instance`](Self::base_types_of_instance)
    /// to fill those in. Only bases whose definition is loaded are walked:
    /// those of this module and of loaded dependencies. A cycle in `Extends`,
    /// which only malformed metadata has, ends the walk.
    ///
    /// ```
    /// use hao::prelude::*;
    ///
    /// let mut module = Module::new("Demo", ModuleKind::Dll, TargetRuntime::NetCore(9));
    /// let base = module.add_type(TypeDef::new(TypeAttributes::Public, "Demo", "Base`1", None));
    /// let base_of_int =
    ///     module.import_generic_instance(TypeDefOrRef::TypeDef(base.clone()), vec![TypeSig::INT32]);
    /// let leaf = module.add_type(TypeDef::new(
    ///     TypeAttributes::Public,
    ///     "Demo",
    ///     "Leaf",
    ///     Some(base_of_int),
    /// ));
    ///
    /// let bases: Vec<_> = leaf.base_types().collect();
    /// assert_eq!(bases, [(base, vec![TypeSig::INT32])]);
    /// ```
    pub fn base_types(&self) -> BaseTypes {
        self.base_types_of_instance(&[])
    }

    /// [`base_types`](Self::base_types) of this type instantiated with
    /// `type_args`: for `class Mid<T> : Base<T[]>` and `[int]`,
    /// `(Base, [int[]])`.
    pub fn base_types_of_instance(&self, type_args: &[TypeSig]) -> BaseTypes {
        BaseTypes {
            current: self.clone(),
            current_type_args: type_args.to_vec(),
            walked: HashSet::from([self.key()]),
            finished: false,
        }
    }
}

impl TypeDef {
    /// Same as [`Entry::base_types`], for `TypeDef::base_types(&ty)` call style.
    pub fn base_types(this: &Entry<TypeDef>) -> BaseTypes {
        this.base_types()
    }
}

impl MemberRef {
    /// The type arguments of the generic instance this member is referenced
    /// on (`int` of `List<int>::Add`); empty when the parent isn't a generic
    /// instance.
    ///
    /// ```
    /// use hao::prelude::{well_known::SystemCollectionsGenericType, *};
    ///
    /// fn main() -> Result<(), hao::error::HaoError> {
    ///     let mut module = Module::new("Demo", ModuleKind::Dll, TargetRuntime::NetCore(9));
    ///     let list = module.corlib_type(SystemCollectionsGenericType::List_1)?;
    ///     let list_of_int = module.import_generic_instance(list, vec![TypeSig::INT32]);
    ///     let clear = module.import_method_on(
    ///         &list_of_int,
    ///         "Clear",
    ///         MethodSig::new_instance(TypeSig::VOID, vec![]),
    ///     )?;
    ///
    ///     let MemberToken::MemberRef(clear) = clear else { unreachable!() };
    ///     assert_eq!(clear.get().parent_type_args(), [TypeSig::INT32]);
    ///     Ok(())
    /// }
    /// ```
    pub fn parent_type_args(&self) -> Vec<TypeSig> {
        match &self.parent {
            MemberRefParent::TypeSpec(spec) => generic_instance_args(&spec.get().signature),
            MemberRefParent::TypeDef(_)
            | MemberRefParent::TypeRef(_)
            | MemberRefParent::ModuleRef(_)
            | MemberRefParent::Method(_) => Vec::new(),
        }
    }
}
