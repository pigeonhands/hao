//! Asking a signature which well-known (or other registry) type it is.

use super::{PrimitiveType, TypeSig};
use crate::dotnet::entries::well_known::{TypeName, WellKnown};
use crate::dotnet::entries::TypeDefOrRef;

/// `name` without a generic arity suffix: ``Func`2`` is `Func`.
fn without_arity(name: &str) -> &str {
    name.split_once('`').map_or(name, |(base, _)| base)
}

impl TypeSig {
    /// Whether this is the well-known type `ty`: its primitive (`int` is
    /// `System.Int32`, `void` is `System.Void`) or a class or value type of
    /// that namespace and name. Custom modifiers and `pinned` are looked
    /// through, and a generic type matches whatever its arity suffix
    /// (``List`1`` is [`List_1`](crate::prelude::well_known::SystemCollectionsGenericType::List_1));
    /// a generic instantiation is not its open type.
    ///
    /// ```
    /// use hao::prelude::{well_known::SystemType, *};
    ///
    /// fn main() -> Result<(), hao::error::HaoError> {
    ///     let mut module = Module::new("Demo", ModuleKind::Dll, TargetRuntime::NetCore(9));
    ///     assert!(TypeSig::INT32.is_well_known(SystemType::Int32));
    ///     assert!(!TypeSig::INT32.is_well_known(SystemType::Int64));
    ///
    ///     let uri = TypeSig::class(module.corlib_type(SystemType::Uri)?);
    ///     assert!(uri.is_well_known(SystemType::Uri));
    ///     Ok(())
    /// }
    /// ```
    pub fn is_well_known(&self, ty: impl Into<WellKnown>) -> bool {
        self.names_type(ty.into())
    }

    /// Whether this names the registry type `ty`, as
    /// [`is_well_known`](Self::is_well_known) does for a [`WellKnown`] type:
    /// any [`TypeName`], such as a custom registry's type or a
    /// `(namespace, name)` pair.
    pub fn names_type(&self, ty: impl TypeName) -> bool {
        let (namespace, name) = ty.type_name();
        // A primitive is encoded as its element type, not a named reference.
        match self.unmodified() {
            TypeSig::Primitive(primitive) => {
                namespace == "System"
                    && (primitive.clr_name() == Some(&*name)
                        || (*primitive == PrimitiveType::Void && name == "Void"))
            }
            TypeSig::Class(named) | TypeSig::ValueType(named) => {
                let is_named = |named_namespace: &str, named_name: &str| {
                    named_namespace == namespace
                        && without_arity(named_name) == without_arity(&name)
                };
                match named {
                    TypeDefOrRef::TypeDef(def) => {
                        def.with(|def| is_named(&def.namespace, &def.name))
                    }
                    TypeDefOrRef::TypeRef(reference) => {
                        reference.with(|reference| is_named(&reference.namespace, &reference.name))
                    }
                    TypeDefOrRef::TypeSpec(_) => is_named(&named.namespace(), &named.name()),
                }
            }
            TypeSig::Ptr(_)
            | TypeSig::ByRef(_)
            | TypeSig::Pinned(_)
            | TypeSig::SzArray(_)
            | TypeSig::Array { .. }
            | TypeSig::GenericInst { .. }
            | TypeSig::Var(_)
            | TypeSig::MVar(_)
            | TypeSig::FnPtr(_)
            | TypeSig::Modified { .. } => false,
        }
    }
}
