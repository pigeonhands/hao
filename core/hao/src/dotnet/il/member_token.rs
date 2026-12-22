//! [`MemberToken`]: an instruction's metadata-token operand, resolved to the
//! type, field or method it names.

use crate::dotnet::entries::well_known::TypeRegistry;
use crate::dotnet::{
    entries::{
        well_known::{WellKnown, WellKnownMethod},
        Entry, Field, MemberRef, MemberRefParent, Method, MethodDefOrRef, MethodSpec, TypeDef,
        TypeDefOrRef, TypeRef, TypeSpec, WeakEntry,
    },
    signature::{MemberRefSig, MethodSig, TypeSig},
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

impl From<MethodDefOrRef> for MemberToken {
    fn from(value: MethodDefOrRef) -> Self {
        match value {
            MethodDefOrRef::Method(m) => Self::Method(m),
            MethodDefOrRef::MemberRef(m) => Self::MemberRef(m),
        }
    }
}

impl MemberToken {
    /// The type token naming `signature`, as `ldtoken`, `box`, `newarr`,
    /// `castclass` and the other type-operand instructions take it: the class
    /// or value type itself, or a type specification for any constructed type
    /// (an array, a generic instance, a pointer, a primitive).
    ///
    /// ```
    /// use hao::dotnet::il::MemberToken;
    /// use hao::dotnet::signature::TypeSig;
    ///
    /// let int_array = MemberToken::for_type(&TypeSig::sz_array(TypeSig::INT32));
    /// assert!(matches!(int_array, MemberToken::TypeSpec(_)));
    /// assert_eq!(int_array.display_name(), "System.Int32[]");
    /// ```
    pub fn for_type(signature: &TypeSig) -> Self {
        match signature {
            TypeSig::ValueType(ty) | TypeSig::Class(ty) => ty.clone().into(),
            TypeSig::Primitive(_)
            | TypeSig::Ptr(_)
            | TypeSig::ByRef(_)
            | TypeSig::Pinned(_)
            | TypeSig::SzArray(_)
            | TypeSig::Array { .. }
            | TypeSig::GenericInst { .. }
            | TypeSig::Var(_)
            | TypeSig::MVar(_)
            | TypeSig::FnPtr(_)
            | TypeSig::Modified { .. } => Self::TypeSpec(Entry::new(TypeSpec {
                signature: signature.clone(),
                custom_attributes: Vec::new(),
            })),
        }
    }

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
            Self::TypeDef(_)
            | Self::TypeRef(_)
            | Self::TypeSpec(_)
            | Self::Method(_)
            | Self::MethodSpec(_) => None,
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
                MemberRefParent::TypeDef(_)
                | MemberRefParent::ModuleRef(_)
                | MemberRefParent::Method(_) => return None,
            };
            let sig = match &m.signature {
                MemberRefSig::Method(sig) => Some(sig),
                MemberRefSig::Field(_) => None,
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
            Self::TypeDef(_) | Self::TypeRef(_) | Self::TypeSpec(_) | Self::Field(_) => None,
        }
    }

    /// The token as a type, or `None` if it is a field or method.
    pub fn as_type(&self) -> Option<TypeDefOrRef> {
        Some(match self {
            Self::TypeDef(t) => TypeDefOrRef::TypeDef(t.clone()),
            Self::TypeRef(t) => TypeDefOrRef::TypeRef(t.clone()),
            Self::TypeSpec(t) => TypeDefOrRef::TypeSpec(t.clone()),
            Self::Field(_) | Self::Method(_) | Self::MemberRef(_) | Self::MethodSpec(_) => {
                return None
            }
        })
    }

    /// A human-readable name for the token, for diagnostics:
    /// `Namespace.Type::Member` for a method or field (a generic method
    /// instance is named by the method it instantiates), the full name for a
    /// type. A declaring type that can't be resolved is left empty.
    pub fn display_name(&self) -> String {
        fn of_definition(declaring_type: &WeakEntry<TypeDef>, name: &str) -> String {
            let declaring = declaring_type
                .upgrade()
                .map(|ty| ty.get().full_name())
                .unwrap_or_default();
            format!("{declaring}::{name}")
        }
        fn of_reference(reference: &Entry<MemberRef>) -> String {
            let reference = reference.get();
            let declaring = reference
                .parent
                .as_type()
                .map(|ty| ty.full_name())
                .unwrap_or_default();
            format!("{declaring}::{}", reference.name)
        }
        fn of_method(method: &Entry<Method>) -> String {
            let method = method.get();
            of_definition(&method.declaring_type, &method.name)
        }
        match self {
            Self::Method(method) => of_method(method),
            Self::Field(field) => {
                let field = field.get();
                of_definition(&field.declaring_type, &field.name)
            }
            Self::MemberRef(reference) => of_reference(reference),
            Self::MethodSpec(spec) => match &spec.get().method {
                MethodDefOrRef::Method(method) => of_method(method),
                MethodDefOrRef::MemberRef(reference) => of_reference(reference),
            },
            Self::TypeDef(ty) => ty.get().full_name(),
            Self::TypeRef(ty) => ty.get().full_name(),
            Self::TypeSpec(ty) => ty.get().full_name(),
        }
    }

    /// The signature of a method operand, used to work out stack usage; `None`
    /// for a field or type token. To read it without cloning, use
    /// [`with_method_sig`](Self::with_method_sig).
    pub fn method_sig(&self) -> Option<MethodSig> {
        self.with_method_sig(MethodSig::clone)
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
            Self::MethodSpec(_)
            | Self::Field(_)
            | Self::TypeDef(_)
            | Self::TypeRef(_)
            | Self::TypeSpec(_) => false,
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
            Self::TypeDef(_) | Self::TypeRef(_) | Self::TypeSpec(_) => None,
        }
    }
}
