//! Common BCL static fields, each carrying its signature: `String.Empty`,
//! `IntPtr.Zero`, `BitConverter.IsLittleEndian`, …
//!
//! A group per declaring type is a `#[derive(FieldRegistry)]` enum; the
//! [`WellKnownField`] aggregate keys them by declaring type, recognizes a field
//! token ([`MemberToken::well_known_field`](crate::dotnet::il::MemberToken::well_known_field))
//! and imports one ([`Module::import_well_known_field`](crate::Module::import_well_known_field)).

use super::{SystemType, WellKnown};
use crate::FieldRegistry;

#[derive(Debug, Copy, Clone, PartialEq, Eq, FieldRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(missing_docs)]
#[registry(on = SystemType::String)]
pub enum StringField {
    #[field(static "Empty" : string)]
    Empty,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, FieldRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(missing_docs)]
#[registry(on = SystemType::Boolean)]
pub enum BooleanField {
    #[field(static "TrueString" : string)]
    TrueString,
    #[field(static "FalseString" : string)]
    FalseString,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, FieldRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(missing_docs)]
#[registry(on = SystemType::BitConverter)]
pub enum BitConverterField {
    #[field(static "IsLittleEndian" : bool)]
    IsLittleEndian,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, FieldRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(missing_docs)]
#[registry(on = SystemType::IntPtr)]
pub enum IntPtrField {
    #[field(static "Zero" : nint)]
    Zero,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, FieldRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(missing_docs)]
#[registry(on = SystemType::UIntPtr)]
pub enum UIntPtrField {
    #[field(static "Zero" : nuint)]
    Zero,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, FieldRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(missing_docs)]
#[registry(on = SystemType::Type)]
pub enum TypeField {
    #[field(static "EmptyTypes" : [{ SystemType::Type }])]
    EmptyTypes,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, FieldRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(missing_docs)]
#[registry(on = SystemType::Decimal)]
pub enum DecimalField {
    #[field(static "Zero" : { SystemType::Decimal })]
    Zero,
    #[field(static "One" : { SystemType::Decimal })]
    One,
    #[field(static "MinusOne" : { SystemType::Decimal })]
    MinusOne,
    #[field(static "MaxValue" : { SystemType::Decimal })]
    MaxValue,
    #[field(static "MinValue" : { SystemType::Decimal })]
    MinValue,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, FieldRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(missing_docs)]
#[registry(on = SystemType::DateTime)]
pub enum DateTimeField {
    #[field(static "MinValue" : { SystemType::DateTime })]
    MinValue,
    #[field(static "MaxValue" : { SystemType::DateTime })]
    MaxValue,
    #[field(static "UnixEpoch" : { SystemType::DateTime })]
    UnixEpoch,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, FieldRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(missing_docs)]
#[registry(on = SystemType::TimeSpan)]
pub enum TimeSpanField {
    #[field(static "Zero" : { SystemType::TimeSpan })]
    Zero,
    #[field(static "MaxValue" : { SystemType::TimeSpan })]
    MaxValue,
    #[field(static "MinValue" : { SystemType::TimeSpan })]
    MinValue,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, FieldRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(missing_docs)]
#[registry(on = SystemType::Guid)]
pub enum GuidField {
    #[field(static "Empty" : { SystemType::Guid })]
    Empty,
}

/// Builds [`WellKnownField`] from the per-type field enums.
macro_rules! well_known_fields {
    ( $( $group:ident($sub:ident) on $declaring:expr ),+ $(,)? ) => {
        /// A common BCL field, keyed by declaring type, e.g.
        /// `WellKnownField::String(StringField::Empty)`.
        #[derive(Debug, Copy, Clone, PartialEq, Eq)]
        #[cfg_attr(feature = "reflect", derive(facet::Facet), repr(C))]
        pub enum WellKnownField {
            $(
                #[doc = concat!("A field of `", stringify!($group), "`.")]
                $group($sub),
            )+
        }

        impl WellKnownField {
            /// The declaring type.
            pub fn declaring(self) -> WellKnown {
                match self { $( Self::$group(_) => $declaring.into(), )+ }
            }

            /// The .NET field name, e.g. `"Empty"`.
            pub fn field_name(self) -> &'static str {
                match self { $( Self::$group(f) => f.field_name(), )+ }
            }

            /// Whether the field is static.
            pub fn is_static(self) -> bool {
                match self { $( Self::$group(f) => f.is_static(), )+ }
            }

            /// The well-known field declared on `declaring` with the given `name`.
            pub fn from_declaring_and_name(declaring: WellKnown, name: &str) -> Option<Self> {
                $(
                    if declaring == $declaring.into() {
                        if let Some(f) = $sub::from_field_name(name) {
                            return Some(Self::$group(f));
                        }
                    }
                )+
                None
            }
        }

        impl crate::dotnet::entries::well_known::RegistryImport for WellKnownField {
            type Imported = crate::dotnet::il::MemberToken;
            fn import_into(self, module: &mut crate::Module) -> crate::error::Result<Self::Imported> {
                match self {
                    $( Self::$group(f) =>
                        crate::dotnet::entries::well_known::RegistryImport::import_into(f, module), )+
                }
            }
        }

        $(
            impl From<$sub> for WellKnownField {
                fn from(f: $sub) -> Self {
                    Self::$group(f)
                }
            }
        )+
    };
}

well_known_fields! {
    String(StringField) on SystemType::String,
    Boolean(BooleanField) on SystemType::Boolean,
    BitConverter(BitConverterField) on SystemType::BitConverter,
    IntPtr(IntPtrField) on SystemType::IntPtr,
    UIntPtr(UIntPtrField) on SystemType::UIntPtr,
    Type(TypeField) on SystemType::Type,
    Decimal(DecimalField) on SystemType::Decimal,
    DateTime(DateTimeField) on SystemType::DateTime,
    TimeSpan(TimeSpanField) on SystemType::TimeSpan,
    Guid(GuidField) on SystemType::Guid,
}
