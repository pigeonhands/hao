use super::{
    well_known::TypeName, CustomAttributeValue, Entry, Event, Field, GenericParam, MemberRef,
    Method, ModuleRef, Param, Property, TypeDef,
};
use crate::dotnet::{il::MemberToken, md::streams::tables_stream::PInvokeMapFlags};
use crate::error::Result;
use crate::sync::Lock;

/// Private memoization slot for [`CustomAttribute::decode`]. Uses the crate's
/// `Lock` so decoding on a shared `&CustomAttribute` works in both the default
/// (`RefCell`) and `sync` (`RwLock`) builds. The cache is transparent: two
/// attributes compare equal and clone regardless of what each has decoded.
#[derive(Default)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), facet(opaque))]
pub(crate) struct DecodeCache(pub(crate) Lock<Option<DecodedValue>>);

/// A decoded value with what it was decoded from. The attribute's fields are
/// public, so the entry only counts while both still match.
pub(crate) struct DecodedValue {
    pub(crate) blob: Vec<u8>,
    pub(crate) constructor: CustomAttributeCtor,
    pub(crate) value: CustomAttributeValue,
}

impl std::fmt::Debug for DecodeCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DecodeCache").finish_non_exhaustive()
    }
}

impl Clone for DecodeCache {
    fn clone(&self) -> Self {
        // A fresh, empty cache; the decoded value is recomputed on demand.
        Self::default()
    }
}

impl PartialEq for DecodeCache {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Eq for DecodeCache {}

/// The constructor a [`CustomAttribute`] is applied with; its declaring type is
/// the attribute type.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
#[cfg_attr(feature = "reflect", repr(C))]
pub enum CustomAttributeCtor {
    /// A constructor of an attribute type defined in this module.
    Method(Entry<Method>),
    /// A constructor of an attribute type from elsewhere.
    MemberRef(Entry<MemberRef>),
}

/// A custom attribute. The value is kept as the raw blob (II.23.3).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct CustomAttribute {
    /// The attribute's constructor, which also identifies its type.
    pub constructor: CustomAttributeCtor,
    /// Constructor arguments and named fields/properties, encoded; see
    /// [`decode`](Self::decode) to read them.
    pub value: Vec<u8>,
    /// Memoized result of [`decode`](Self::decode); not part of the attribute's
    /// identity (ignored by `PartialEq`/`Clone`).
    #[cfg_attr(feature = "reflect", facet(skip))]
    pub(crate) decoded: DecodeCache,
}

impl TryFrom<MemberToken> for CustomAttributeCtor {
    type Error = MemberToken;

    fn try_from(value: MemberToken) -> std::result::Result<Self, MemberToken> {
        match value {
            MemberToken::Method(m) => Ok(Self::Method(m)),
            MemberToken::MemberRef(m) => Ok(Self::MemberRef(m)),
            other => Err(other),
        }
    }
}

impl CustomAttribute {
    /// An attribute applied with its parameterless constructor, like `[Serializable]`.
    pub fn without_arguments(constructor: CustomAttributeCtor) -> Self {
        // The prolog and a zero count of named arguments.
        Self {
            constructor,
            value: vec![0x01, 0x00, 0x00, 0x00],
            decoded: DecodeCache::default(),
        }
    }

    /// Full name of the attribute type.
    pub fn type_name(&self) -> String {
        match &self.constructor {
            CustomAttributeCtor::Method(m) => m
                .get()
                .declaring_type
                .upgrade()
                .map(|t| t.get().full_name())
                .unwrap_or_default(),
            CustomAttributeCtor::MemberRef(m) => m
                .get()
                .parent
                .as_type()
                .map(|t| t.full_name())
                .unwrap_or_default(),
        }
    }

    /// Whether the attribute's type is `ty`, e.g.
    /// `ca.is_type(SystemReflectionType::DefaultMemberAttribute)`.
    pub fn is_type(&self, ty: impl TypeName) -> bool {
        match &self.constructor {
            CustomAttributeCtor::Method(m) => m
                .get()
                .declaring_type
                .upgrade()
                .is_some_and(|t| t.get().full_name_is(ty)),
            CustomAttributeCtor::MemberRef(m) => {
                m.get().parent.as_type().is_some_and(|t| t.full_name_is(ty))
            }
        }
    }
}

/// An entry that carries custom attributes — a type, field, property, method,
/// event, parameter or generic parameter. Provides the fluent `with_attribute`
/// builders so an attribute can be attached while constructing any of them, not
/// only methods.
///
/// ```
/// use hao::prelude::*;
///
/// fn main() -> Result<(), hao::error::HaoError> {
///     let mut module = Module::new("Demo", ModuleKind::Dll, TargetRuntime::NetCore(9));
///     // `[Serializable]` on a field, attached while building the field.
///     let serializable = module.corlib_attribute(("System", "SerializableAttribute"))?;
///     let field = Field::new(FieldFlags::Public, "value", FieldSig { ty: TypeSig::INT32 })
///         .with_attribute(serializable);
///     assert_eq!(field.custom_attributes.len(), 1);
///     Ok(())
/// }
/// ```
///
/// The argument form, [`with_attribute_args`](Self::with_attribute_args), takes a
/// [`CustomAttributeValue`] built fluently — `CustomAttributeValue::default()`
/// `.arg(1).arg("x").property("Bar", 2)` encodes `[Foo(1, "x", Bar = 2)]`.
pub trait HasCustomAttributes: Sized {
    /// The entry's custom attributes.
    fn custom_attributes(&self) -> &[CustomAttribute];

    /// The entry's custom attribute list, for editing in place.
    fn custom_attributes_mut(&mut self) -> &mut Vec<CustomAttribute>;

    /// Whether the entry carries an attribute whose type is `ty` — a filter
    /// predicate usable on any attribute holder, e.g.
    /// `ty.has_attribute(SystemRuntimeInteropServicesType::ComVisibleAttribute)`.
    fn has_attribute(&self, ty: impl TypeName) -> bool {
        let (namespace, name) = ty.type_name();
        self.custom_attributes()
            .iter()
            .any(|ca| ca.is_type((namespace.as_ref(), name.as_ref())))
    }

    /// Attaches an already-built `attribute`.
    fn add_attribute(&mut self, attribute: CustomAttribute) {
        self.custom_attributes_mut().push(attribute);
    }

    /// Attaches an attribute applied with its parameterless constructor, like
    /// `[Serializable]`.
    fn with_attribute(mut self, constructor: CustomAttributeCtor) -> Self {
        self.add_attribute(CustomAttribute::without_arguments(constructor));
        self
    }

    /// Attaches an attribute applied with `constructor` and the positional and
    /// named arguments in `value`, like `[Foo(1, "x", Bar = 2)]`. Fails only if a
    /// string or array argument is too long to encode.
    fn with_attribute_args(
        mut self,
        constructor: CustomAttributeCtor,
        value: &CustomAttributeValue,
    ) -> Result<Self> {
        self.add_attribute(CustomAttribute::new(constructor, value)?);
        Ok(self)
    }
}

macro_rules! has_custom_attributes {
    ($($ty:ty),+ $(,)?) => {$(
        impl HasCustomAttributes for $ty {
            fn custom_attributes(&self) -> &[CustomAttribute] {
                &self.custom_attributes
            }
            fn custom_attributes_mut(&mut self) -> &mut Vec<CustomAttribute> {
                &mut self.custom_attributes
            }
        }
    )+};
}

has_custom_attributes!(TypeDef, Field, Property, Method, Event, Param, GenericParam);

/// Declarative security (II.22.11). The permission set is the raw blob.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct DeclSecurity {
    /// The `SecurityAction`, e.g. 2 for `Demand`.
    pub action: u16,
    /// The encoded permission set.
    pub permission_set: Vec<u8>,
    /// Attributes applied to this row.
    pub custom_attributes: Vec<super::CustomAttribute>,
}

/// P/Invoke information for a method or field.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct ImplMap {
    /// Character set, calling convention, `SetLastError` and name mangling options.
    pub flags: PInvokeMapFlags,
    /// The native function's name (`EntryPoint`).
    pub import_name: String,
    /// The native library it's imported from.
    pub scope: Entry<ModuleRef>,
}
