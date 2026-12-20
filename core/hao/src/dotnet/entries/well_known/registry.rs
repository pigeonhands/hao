//! The registry traits: what `#[derive(NamespaceRegistry)]`, `#[derive(TypeRegistry)]`
//! and `#[derive(MethodRegistry)]` implement, so code can be generic over any
//! registry: hao's own catalog (`WellKnownNamespace`, `WellKnown`,
//! `WellKnownMethod`) or a user's for a custom DLL.
//!
//! The derives also generate the same methods as inherent `const fn`s, for
//! `const`/`static` use; the traits call those.
//!
//! ```
//! use hao::dotnet::entries::well_known::{NamespaceRegistry, WellKnownNamespace};
//!
//! fn names<N: NamespaceRegistry>() -> Vec<&'static str> {
//!     N::ALL.iter().map(|n| n.name()).collect()
//! }
//! assert!(names::<WellKnownNamespace>().contains(&"System.Text"));
//! ```

use super::{RegistryImport, TypeName};
use crate::dotnet::entries::{ResolutionScope, TypeDefOrRef};
use crate::dotnet::signature::TypeSig;

/// An enum naming .NET namespaces, and the aggregate of the type registries in them.
pub trait NamespaceRegistry: Copy + Eq + 'static {
    /// The aggregate type enum the derive generates (hao's `WellKnown`).
    type Types: TypeRegistry;

    /// Every namespace, in declaration order.
    const ALL: &'static [Self];

    /// The namespace's .NET name, e.g. `"System.Text"`.
    fn name(self) -> &'static str;

    /// The namespace named `name`, if the registry has it.
    fn from_name(name: &str) -> Option<Self>;

    /// The namespace `ty` is declared in; a nested type's is its enclosing type's.
    fn of(ty: Self::Types) -> Self;
}

/// An enum naming .NET types.
pub trait TypeRegistry: Sized + TypeName + RegistryImport<Imported = TypeSig> {
    /// The assembly a type names: `WellKnownModule`, or `&'static str` for a
    /// custom DLL.
    type Module;

    /// The namespace the types are in (empty for an aggregate spanning several).
    const NAMESPACE: &'static str;

    /// The namespace as metadata records it: empty for a nested type.
    fn metadata_namespace(&self) -> &'static str;

    /// The name as metadata records it, with a generic type's arity (``List`1``).
    fn metadata_name(&self) -> &'static str;

    /// The assembly the type lives in.
    fn module(&self) -> Self::Module;

    /// The top-level type `namespace.name` (as in metadata), if the registry has it.
    fn from_full_name(namespace: &str, name: &str) -> Option<Self>;

    /// The nested type `name` whose enclosing type `is_enclosing` accepts, given
    /// that type's `(metadata namespace, metadata name)`. One level is compared:
    /// a type nested two deep is matched by its enclosing type's name alone.
    fn from_nested_in(name: &str, is_enclosing: impl Fn(&str, &str) -> bool) -> Option<Self>;

    /// The registry's type that `ty` names: by namespace and name, a nested type
    /// through its enclosing type, a constructed generic (`List<int>`) as its
    /// open type.
    fn from_type(ty: &TypeDefOrRef) -> Option<Self> {
        match ty {
            TypeDefOrRef::TypeRef(r) => {
                let r = r.get();
                match &r.scope {
                    Some(ResolutionScope::TypeRef(parent)) => {
                        let parent = parent.get();
                        Self::from_nested_in(&r.name, |namespace, name| {
                            parent.namespace == namespace && parent.name == name
                        })
                    }
                    _ => Self::from_full_name(&r.namespace, &r.name),
                }
            }
            TypeDefOrRef::TypeDef(d) => {
                let d = d.get();
                match d.declaring_type.upgrade() {
                    Some(parent) => {
                        let parent = parent.get();
                        Self::from_nested_in(&d.name, |namespace, name| {
                            parent.namespace == namespace && parent.name == name
                        })
                    }
                    None => Self::from_full_name(&d.namespace, &d.name),
                }
            }
            TypeDefOrRef::TypeSpec(spec) => {
                // Unwrap TypeSpecs naming TypeSpecs a bounded number of times,
                // so one edited to name itself can't recurse forever.
                let mut current = spec.get().signature.type_def_or_ref()?.clone();
                for _ in 0..MAX_TYPE_SPEC_DEPTH {
                    let TypeDefOrRef::TypeSpec(inner) = &current else {
                        return Self::from_type(&current);
                    };
                    let next = inner.get().signature.type_def_or_ref()?.clone();
                    current = next;
                }
                None
            }
        }
    }
}

/// How many TypeSpecs naming TypeSpecs [`TypeRegistry::from_type`] follows.
/// Signatures read from an image never chain them (a TypeSpec in a
/// `class`/`valuetype` element is rejected), so only an in-memory edit reaches
/// past one level.
const MAX_TYPE_SPEC_DEPTH: usize = 16;

/// An enum naming a type's methods, or an aggregate of such (hao's `WellKnownMethod`).
pub trait MethodRegistry: Sized {
    /// The registry of the type that declares the methods.
    type Declaring: TypeRegistry;

    /// The declaring type.
    fn declaring(&self) -> Self::Declaring;

    /// The method's metadata name (`"get_Name"`, `".ctor"`).
    fn method_name(&self) -> &'static str;

    /// Whether the method has a receiver (constructors included).
    fn is_instance(&self) -> bool;

    /// The parameter count, `this` not counted.
    fn param_count(&self) -> i32;

    /// The method's generic parameter count.
    fn generic_param_count(&self) -> u32;

    /// The method `name` of `declaring` whose parameters are `params`; `None`
    /// when no overload of that name matches.
    fn from_declaring_name_and_params(
        declaring: Self::Declaring,
        name: &str,
        params: &[TypeSig],
    ) -> Option<Self>;

    /// As [`Self::from_declaring_name_and_params`], and among overloads that
    /// differ only in their return type, the one returning `ret`. By default
    /// the return type isn't looked at; the derive overrides this.
    fn from_declaring_name_and_signature(
        declaring: Self::Declaring,
        name: &str,
        params: &[TypeSig],
        ret: &TypeSig,
    ) -> Option<Self> {
        let _ = ret;
        Self::from_declaring_name_and_params(declaring, name, params)
    }
}
