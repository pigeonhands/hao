//! [`MemberToken`]: an instruction's metadata-token operand, resolved to the
//! type, field or method it names.

use crate::dotnet::entries::well_known::TypeRegistry;
use crate::dotnet::{
    entries::{
        well_known::{WellKnown, WellKnownMethod},
        Entry, Field, MemberRef, MemberRefParent, Method, MethodDefOrRef, MethodSpec, TypeDef,
        TypeDefOrRef, TypeRef, TypeSpec,
    },
    signature::MethodSig,
};

/// A metadata token operand, resolved to its entry: the type, field or method
/// an instruction such as `call`, `ldfld` or `newarr` refers to.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
#[cfg_attr(feature = "reflect", repr(C))]
pub enum MemberToken {
    /// A type defined in this module.
    TypeDef(Entry<TypeDef>),
    /// A type from another assembly or module.
    TypeRef(Entry<TypeRef>),
    /// A constructed type (generic instance, array, pointer).
    TypeSpec(Entry<TypeSpec>),
    /// A field defined in this module.
    Field(Entry<Field>),
    /// A method defined in this module.
    Method(Entry<Method>),
    /// A method or field of another type, by reference.
    MemberRef(Entry<MemberRef>),
    /// A generic method instance.
    MethodSpec(Entry<MethodSpec>),
}

impl From<&MemberToken> for MemberToken {
    fn from(value: &MemberToken) -> Self {
        value.clone()
    }
}

impl From<TypeDefOrRef> for MemberToken {
    fn from(value: TypeDefOrRef) -> Self {
        match value {
            TypeDefOrRef::TypeDef(t) => Self::TypeDef(t),
            TypeDefOrRef::TypeRef(t) => Self::TypeRef(t),
            TypeDefOrRef::TypeSpec(t) => Self::TypeSpec(t),
        }
    }
}

macro_rules! member_token_from {
    ($($variant:ident),*) => {$(
        impl From<Entry<$variant>> for MemberToken {
            fn from(value: Entry<$variant>) -> Self {
                Self::$variant(value)
            }
        }
    )*};
}

member_token_from!(TypeDef, TypeRef, TypeSpec, Field, Method, MemberRef, MethodSpec);

impl From<crate::dotnet::entries::MethodDefOrRef> for MemberToken {
    fn from(value: crate::dotnet::entries::MethodDefOrRef) -> Self {
        match value {
            crate::dotnet::entries::MethodDefOrRef::Method(m) => Self::Method(m),
            crate::dotnet::entries::MethodDefOrRef::MemberRef(m) => Self::MemberRef(m),
        }
    }
}

impl MemberToken {
    /// The well-known BCL method this token refers to, if any, resolved by the
    /// referenced method's declaring type and name — e.g. a `call` to
    /// `System.Text.Encoding::GetString` returns
    /// `Some(WellKnownMethod::Encoding(EncodingMethod::GetString))`. Returns
    /// `None` for an in-module method or any non-method token.
    pub fn well_known_method(&self) -> Option<WellKnownMethod> {
        self.registry_method::<WellKnownMethod>()
    }

    /// The method of registry `R` this token refers to, if any: its declaring
    /// type is one of `R::Declaring`'s, and its name (and, among overloads, its
    /// parameters and return type) one of the type's methods in `R`. `None`
    /// for a member reference to a field.
    pub fn registry_method<R: crate::dotnet::entries::well_known::MethodRegistry>(
        &self,
    ) -> Option<R> {
        self.with_method_ref(|name, declaring: R::Declaring, sig| {
            let sig = sig?;
            R::from_declaring_name_and_signature(declaring, name, &sig.params, &sig.ret)
        })?
    }

    /// The well-known BCL field this token refers to, if any, by the field's
    /// declaring type and name: an `ldsfld` of `System.String::Empty` gives
    /// `Some(WellKnownField::String(StringField::Empty))`. A field of a
    /// generic instance (a TypeSpec parent) is looked up on its open type.
    /// `None` for a method token or a field of a type that isn't well-known.
    pub fn well_known_field(&self) -> Option<crate::dotnet::entries::well_known::WellKnownField> {
        use crate::dotnet::entries::well_known::WellKnownField;
        use crate::dotnet::signature::MemberRefSig;
        match self {
            Self::MemberRef(m) => {
                let m = m.get();
                if !matches!(m.signature, MemberRefSig::Field(_)) {
                    return None;
                }
                let declaring = match &m.parent {
                    MemberRefParent::TypeRef(t) => t.get().well_known()?,
                    MemberRefParent::TypeSpec(t) => {
                        WellKnown::from_type(&TypeDefOrRef::TypeSpec(t.clone()))?
                    }
                    MemberRefParent::TypeDef(_)
                    | MemberRefParent::ModuleRef(_)
                    | MemberRefParent::Method(_) => return None,
                };
                WellKnownField::from_declaring_and_name(declaring, &m.name)
            }
            // A field defined here is well-known only when this module is the
            // library declaring it.
            Self::Field(f) => {
                let f = f.get();
                let ty = f.declaring_type.upgrade()?;
                let declaring = {
                    let ty = ty.get();
                    WellKnown::from_full_name(&ty.namespace, &ty.name)?
                };
                WellKnownField::from_declaring_and_name(declaring, &f.name)
            }
            _ => None,
        }
    }

    /// Runs `f` on the referenced method's name, its declaring type as one of
    /// registry `T`'s, and its signature, borrowed from the entries: `None` when
    /// the token isn't a method or `T` doesn't have the type.
    fn with_method_ref<T: TypeRegistry, R>(
        &self,
        f: impl FnOnce(&str, T, Option<&MethodSig>) -> R,
    ) -> Option<R> {
        fn of_ref<T: TypeRegistry, R>(
            m: &Entry<MemberRef>,
            f: impl FnOnce(&str, T, Option<&MethodSig>) -> R,
        ) -> Option<R> {
            let m = m.get();
            let declaring = match &m.parent {
                MemberRefParent::TypeRef(t) => T::from_type(&TypeDefOrRef::TypeRef(t.clone()))?,
                // A member of an instantiated generic (`IEnumerable<int>`): the
                // parent is a TypeSpec, which names its open generic type.
                MemberRefParent::TypeSpec(t) => T::from_type(&TypeDefOrRef::TypeSpec(t.clone()))?,
                _ => return None,
            };
            let sig = match &m.signature {
                crate::dotnet::signature::MemberRefSig::Method(sig) => Some(sig),
                _ => None,
            };
            Some(f(&m.name, declaring, sig))
        }
        fn of_def<T: TypeRegistry, R>(
            m: &Entry<Method>,
            f: impl FnOnce(&str, T, Option<&MethodSig>) -> R,
        ) -> Option<R> {
            let m = m.get();
            let declaring = T::from_type(&TypeDefOrRef::TypeDef(m.declaring_type.upgrade()?))?;
            Some(f(&m.name, declaring, Some(&m.signature)))
        }
        match self {
            Self::MemberRef(m) => of_ref(m, f),
            Self::Method(m) => of_def(m, f),
            Self::MethodSpec(ms) => match &ms.get().method {
                MethodDefOrRef::Method(m) => of_def(m, f),
                MethodDefOrRef::MemberRef(m) => of_ref(m, f),
            },
            _ => None,
        }
    }

    /// The token as a type, or `None` if it is a field or method.
    pub fn as_type(&self) -> Option<TypeDefOrRef> {
        Some(match self {
            Self::TypeDef(t) => TypeDefOrRef::TypeDef(t.clone()),
            Self::TypeRef(t) => TypeDefOrRef::TypeRef(t.clone()),
            Self::TypeSpec(t) => TypeDefOrRef::TypeSpec(t.clone()),
            _ => return None,
        })
    }

    /// A human-readable `Namespace.Type::Member` name for the token, for
    /// diagnostics. Unresolved parts fall back to an empty string.
    pub fn display_name(&self) -> String {
        match self {
            Self::Method(m) => {
                let g = m.get();
                let ty = g
                    .declaring_type
                    .upgrade()
                    .map(|t| t.get().full_name())
                    .unwrap_or_default();
                format!("{ty}::{}", g.name)
            }
            Self::Field(f) => {
                let g = f.get();
                let ty = g
                    .declaring_type
                    .upgrade()
                    .map(|t| t.get().full_name())
                    .unwrap_or_default();
                format!("{ty}::{}", g.name)
            }
            Self::MemberRef(mr) => {
                let g = mr.get();
                let class = g
                    .parent
                    .as_type()
                    .map(|t| t.full_name())
                    .unwrap_or_default();
                format!("{class}::{}", g.name)
            }
            Self::MethodSpec(s) => {
                // A generic method instance; name it by its underlying def/ref so
                // the declaring type is included (e.g. for AppendFormatted<T>).
                use crate::dotnet::entries::MethodDefOrRef;
                match &s.get().method {
                    MethodDefOrRef::Method(m) => {
                        let g = m.get();
                        let ty = g
                            .declaring_type
                            .upgrade()
                            .map(|t| t.get().full_name())
                            .unwrap_or_default();
                        format!("{ty}::{}", g.name)
                    }
                    MethodDefOrRef::MemberRef(mr) => {
                        let g = mr.get();
                        let class = g
                            .parent
                            .as_type()
                            .map(|t| t.full_name())
                            .unwrap_or_default();
                        format!("{class}::{}", g.name)
                    }
                }
            }
            Self::TypeDef(t) => t.get().full_name(),
            Self::TypeRef(t) => t.get().full_name(),
            Self::TypeSpec(_) => "<typespec>".into(),
        }
    }

    /// The signature of a method operand, used to work out stack usage.
    pub fn method_sig(&self) -> Option<MethodSig> {
        match self {
            Self::Method(m) => Some(m.get().signature.clone()),
            Self::MemberRef(m) => match &m.get().signature {
                crate::dotnet::signature::MemberRefSig::Method(sig) => Some(sig.clone()),
                _ => None,
            },
            Self::MethodSpec(m) => match &m.get().method {
                crate::dotnet::entries::MethodDefOrRef::Method(m) => {
                    Some(m.get().signature.clone())
                }
                crate::dotnet::entries::MethodDefOrRef::MemberRef(m) => match &m.get().signature {
                    crate::dotnet::signature::MemberRefSig::Method(sig) => Some(sig.clone()),
                    _ => None,
                },
            },
            _ => None,
        }
    }

    /// The number of declared parameters of a method operand, excluding `this`.
    pub fn param_count(&self) -> Option<usize> {
        self.with_method_sig(|sig| sig.params.len())
    }

    /// Whether a method operand has a `this` receiver (an instance method).
    pub fn has_this(&self) -> bool {
        self.with_method_sig(MethodSig::has_this).unwrap_or(false)
    }

    /// Whether a method operand returns a value (its return type is not `void`).
    pub fn returns_value(&self) -> Option<bool> {
        self.with_method_sig(|sig| !sig.ret.is_void())
    }

    /// Whether this is a constructor method (named `.ctor`).
    pub fn is_ctor(&self) -> bool {
        use crate::dotnet::entries::MethodSpecialName;
        match self {
            Self::Method(m) => m.get().is_ctor(),
            Self::MemberRef(m) => m.get().name.parse() == Ok(MethodSpecialName::Ctor),
            _ => false,
        }
    }

    /// The member's simple name (just the method/field/type name, without its
    /// declaring type or namespace); empty for a [`TypeSpec`](Self::TypeSpec).
    /// See [`display_name`](Self::display_name) for a qualified form.
    pub fn name(&self) -> String {
        match self {
            Self::Method(m) => m.get().name.clone(),
            Self::MemberRef(m) => m.get().name.clone(),
            Self::MethodSpec(m) => m.get().method.name(),
            Self::Field(f) => f.get().name.clone(),
            Self::TypeDef(t) => t.get().name.clone(),
            Self::TypeRef(t) => t.get().name.clone(),
            Self::TypeSpec(_) => String::new(),
        }
    }

    /// The type that declares this member (a method's or field's owning type).
    /// `None` for type tokens and unresolved parents — use [`as_type`](Self::as_type)
    /// for the type a type token *is*.
    pub fn declaring_type(&self) -> Option<TypeDefOrRef> {
        match self {
            Self::Method(m) => m.get().declaring_type.upgrade().map(TypeDefOrRef::TypeDef),
            Self::Field(f) => f.get().declaring_type.upgrade().map(TypeDefOrRef::TypeDef),
            Self::MemberRef(m) => m.get().parent.as_type(),
            Self::MethodSpec(m) => match &m.get().method {
                MethodDefOrRef::Method(d) => {
                    d.get().declaring_type.upgrade().map(TypeDefOrRef::TypeDef)
                }
                MethodDefOrRef::MemberRef(r) => r.get().parent.as_type(),
            },
            _ => None,
        }
    }
}
