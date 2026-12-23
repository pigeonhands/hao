//! Building a [`Constant`] from a value, and setting one on the field,
//! parameter or property it belongs to.

use super::{Constant, ConstantValue, Field, Param, Property};
use crate::dotnet::md::streams::tables_stream::{FieldFlags, ParamFlags, PropertyFlags};
use crate::dotnet::signature::ElementType;

impl Constant {
    /// The constant holding `value`: a `bool`, an integer of any width, an
    /// `f32` or `f64`, a string, or a [`ConstantValue`] (which also covers a
    /// UTF-16 code unit and `null`).
    ///
    /// ```
    /// use hao::dotnet::entries::{Constant, ConstantValue};
    /// use hao::dotnet::signature::ElementType;
    ///
    /// let answer = Constant::new(42i32);
    /// assert_eq!(answer.element_type, ElementType::I4);
    /// assert_eq!(answer.value, [42, 0, 0, 0]);
    /// assert_eq!(answer.decode(), Some(ConstantValue::I4(42)));
    ///
    /// assert_eq!(Constant::new("hi").value, [b'h', 0, b'i', 0]);
    /// assert_eq!(Constant::new(true).decode(), Some(ConstantValue::Bool(true)));
    /// assert_eq!(Constant::new(ConstantValue::Null), Constant::null());
    /// ```
    pub fn new(value: impl Into<ConstantValue>) -> Self {
        value.into().encode()
    }

    /// The `null` reference constant: the default of a parameter of a
    /// reference type (`string name = null`).
    pub fn null() -> Self {
        ConstantValue::Null.encode()
    }

    /// A `char` constant, or `None` when `value` is outside the Basic
    /// Multilingual Plane: a `System.Char` is one UTF-16 code unit.
    pub fn char(value: char) -> Option<Self> {
        ConstantValue::char(value).map(|value| value.encode())
    }

    /// A string constant of exactly these UTF-16 code units, which need not
    /// be valid UTF-16 (a .NET string may hold an unpaired surrogate, which a
    /// Rust `String` can't).
    pub fn from_utf16(units: &[u16]) -> Self {
        Self {
            element_type: ElementType::String,
            value: units.iter().flat_map(|unit| unit.to_le_bytes()).collect(),
        }
    }

    /// The exact UTF-16 code units of a string constant; `None` for any other
    /// constant. [`decode`](Self::decode) gives the string with U+FFFD in
    /// place of each unpaired surrogate.
    pub fn utf16_units(&self) -> Option<Vec<u16>> {
        if self.element_type != ElementType::String {
            return None;
        }
        Some(
            self.value
                .as_chunks::<2>()
                .0
                .iter()
                .map(|unit| u16::from_le_bytes(*unit))
                .collect(),
        )
    }
}

impl ConstantValue {
    /// A `System.Char` value, or `None` when `value` is outside the Basic
    /// Multilingual Plane and so takes two UTF-16 code units.
    pub fn char(value: char) -> Option<Self> {
        u16::try_from(u32::from(value)).ok().map(Self::Char)
    }

    /// The element type a constant of this value is stored with; `Class` for
    /// [`Null`](Self::Null).
    pub fn element_type(&self) -> ElementType {
        match self {
            Self::Bool(_) => ElementType::Boolean,
            Self::Char(_) => ElementType::Char,
            Self::I1(_) => ElementType::I1,
            Self::U1(_) => ElementType::U1,
            Self::I2(_) => ElementType::I2,
            Self::U2(_) => ElementType::U2,
            Self::I4(_) => ElementType::I4,
            Self::U4(_) => ElementType::U4,
            Self::I8(_) => ElementType::I8,
            Self::U8(_) => ElementType::U8,
            Self::R4(_) => ElementType::R4,
            Self::R8(_) => ElementType::R8,
            Self::String(_) => ElementType::String,
            Self::Null => ElementType::Class,
        }
    }

    /// The [`Constant`] holding this value: its element type and the value
    /// as the little-endian blob of the Constant table (ECMA-335 II.22.9). A
    /// string is stored as its UTF-16 code units with no terminator, `null`
    /// as four zero bytes. [`Constant::decode`] is the inverse.
    pub fn encode(&self) -> Constant {
        let value = match self {
            Self::Bool(value) => vec![u8::from(*value)],
            Self::Char(value) => value.to_le_bytes().to_vec(),
            Self::I1(value) => value.to_le_bytes().to_vec(),
            Self::U1(value) => value.to_le_bytes().to_vec(),
            Self::I2(value) => value.to_le_bytes().to_vec(),
            Self::U2(value) => value.to_le_bytes().to_vec(),
            Self::I4(value) => value.to_le_bytes().to_vec(),
            Self::U4(value) => value.to_le_bytes().to_vec(),
            Self::I8(value) => value.to_le_bytes().to_vec(),
            Self::U8(value) => value.to_le_bytes().to_vec(),
            Self::R4(value) => value.to_le_bytes().to_vec(),
            Self::R8(value) => value.to_le_bytes().to_vec(),
            Self::String(value) => value.encode_utf16().flat_map(u16::to_le_bytes).collect(),
            Self::Null => vec![0; 4],
        };
        Constant {
            element_type: self.element_type(),
            value,
        }
    }
}

macro_rules! constant_value_from {
    ($($rust:ty => $variant:ident,)*) => {
        $(
            impl From<$rust> for ConstantValue {
                fn from(value: $rust) -> Self {
                    Self::$variant(value)
                }
            }
        )*
    };
}

constant_value_from! {
    bool => Bool,
    i8 => I1,
    u8 => U1,
    i16 => I2,
    u16 => U2,
    i32 => I4,
    u32 => U4,
    i64 => I8,
    u64 => U8,
    f32 => R4,
    f64 => R8,
    String => String,
}

impl From<&str> for ConstantValue {
    fn from(value: &str) -> Self {
        Self::String(value.to_owned())
    }
}

impl From<ConstantValue> for Constant {
    fn from(value: ConstantValue) -> Self {
        value.encode()
    }
}

impl From<&ConstantValue> for Constant {
    fn from(value: &ConstantValue) -> Self {
        value.encode()
    }
}

impl Field {
    /// Sets or clears the field's constant, keeping the `HasDefault` flag in
    /// step with it (the flag says a Constant row exists).
    ///
    /// A C# `const` is also `static` and `Literal`; an enum member is a
    /// `public static literal` field of the enum's type whose constant has
    /// the underlying type. Those flags are the caller's to set.
    ///
    /// ```
    /// use hao::prelude::*;
    ///
    /// let flags = FieldFlags::Public | FieldFlags::Static | FieldFlags::Literal;
    /// let mut limit = Field::new(flags, "Limit", FieldSig { ty: TypeSig::INT32 });
    /// limit.set_constant(Some(Constant::new(100i32)));
    /// assert!(limit.flags.contains(FieldFlags::HasDefault));
    /// assert_eq!(limit.constant.as_ref().unwrap().as_i64(), Some(100));
    ///
    /// limit.set_constant(None);
    /// assert!(!limit.flags.contains(FieldFlags::HasDefault));
    /// ```
    pub fn set_constant(&mut self, constant: Option<Constant>) {
        self.flags.set(FieldFlags::HasDefault, constant.is_some());
        self.constant = constant;
    }
}

impl Param {
    /// Sets or clears the parameter's default value, keeping the
    /// `HasDefault` flag in step with it. A C# optional parameter is also
    /// `Optional`; that flag is the caller's to set.
    pub fn set_constant(&mut self, constant: Option<Constant>) {
        self.flags.set(ParamFlags::HasDefault, constant.is_some());
        self.constant = constant;
    }
}

impl Property {
    /// Sets or clears the property's constant, keeping the `HasDefault` flag
    /// in step with it.
    pub fn set_constant(&mut self, constant: Option<Constant>) {
        self.flags
            .set(PropertyFlags::HasDefault, constant.is_some());
        self.constant = constant;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_value_kind_encodes_and_decodes_back() {
        let values = [
            ConstantValue::Bool(true),
            ConstantValue::Bool(false),
            ConstantValue::Char(0x263A),
            ConstantValue::I1(-2),
            ConstantValue::U1(250),
            ConstantValue::I2(-300),
            ConstantValue::U2(65000),
            ConstantValue::I4(i32::MIN),
            ConstantValue::U4(u32::MAX),
            ConstantValue::I8(i64::MIN),
            ConstantValue::U8(u64::MAX),
            ConstantValue::R4(1.5),
            ConstantValue::R8(-2.25),
            ConstantValue::String("h\u{e9}llo \u{1F600}".into()),
            ConstantValue::String(String::new()),
            ConstantValue::Null,
        ];
        for value in values {
            let constant = value.encode();
            assert_eq!(constant.element_type, value.element_type());
            assert_eq!(constant.decode(), Some(value.clone()), "{value:?}");
            assert_eq!(Constant::from(&value), constant);
            assert_eq!(Constant::new(value), constant);
        }
    }

    #[test]
    fn rust_values_pick_their_element_type() {
        let encoded = |constant: Constant| (constant.element_type, constant.value);
        assert_eq!(
            encoded(Constant::new(true)),
            (ElementType::Boolean, vec![1])
        );
        assert_eq!(encoded(Constant::new(-1i8)), (ElementType::I1, vec![0xFF]));
        assert_eq!(encoded(Constant::new(7u8)), (ElementType::U1, vec![7]));
        assert_eq!(
            encoded(Constant::new(-2i16)),
            (ElementType::I2, vec![0xFE, 0xFF])
        );
        assert_eq!(
            encoded(Constant::new(258u16)),
            (ElementType::U2, vec![2, 1])
        );
        assert_eq!(
            encoded(Constant::new(1i32)),
            (ElementType::I4, vec![1, 0, 0, 0])
        );
        assert_eq!(
            encoded(Constant::new(1u32)),
            (ElementType::U4, vec![1, 0, 0, 0])
        );
        assert_eq!(
            encoded(Constant::new(1i64)),
            (ElementType::I8, vec![1, 0, 0, 0, 0, 0, 0, 0])
        );
        assert_eq!(
            encoded(Constant::new(u64::MAX)),
            (ElementType::U8, vec![0xFF; 8])
        );
        assert_eq!(
            encoded(Constant::new(1.0f32)),
            (ElementType::R4, 1.0f32.to_le_bytes().to_vec())
        );
        assert_eq!(
            encoded(Constant::new(1.0f64)),
            (ElementType::R8, 1.0f64.to_le_bytes().to_vec())
        );
        assert_eq!(
            encoded(Constant::new("A\u{e9}")),
            (ElementType::String, vec![0x41, 0, 0xE9, 0])
        );
        assert_eq!(
            encoded(Constant::new(String::from("A"))),
            (ElementType::String, vec![0x41, 0])
        );
        assert_eq!(encoded(Constant::null()), (ElementType::Class, vec![0; 4]));
        assert_eq!(
            encoded(Constant::char('A').unwrap()),
            (ElementType::Char, vec![0x41, 0])
        );
        // One code unit can't hold a character outside the BMP.
        assert_eq!(Constant::char('\u{1F600}'), None);
        // NaN keeps its bits.
        let nan = Constant::new(f64::NAN);
        assert_eq!(nan.value, f64::NAN.to_le_bytes());
    }

    #[test]
    fn a_string_keeps_code_units_a_rust_string_cannot_hold() {
        let units = [0x61u16, 0xD800, 0x62];
        let constant = Constant::from_utf16(&units);
        assert_eq!(constant.utf16_units().as_deref(), Some(&units[..]));
        assert_eq!(constant.as_string().as_deref(), Some("a\u{FFFD}b"));
        assert_eq!(Constant::new(1i32).utf16_units(), None);
    }

    #[test]
    fn setting_a_constant_keeps_the_has_default_flag_in_step() {
        let mut field = Field::default();
        field.set_constant(Some(Constant::new(1i32)));
        assert!(field.flags.contains(FieldFlags::HasDefault));
        field.set_constant(None);
        assert_eq!(
            (field.flags, field.constant.clone()),
            (FieldFlags::empty(), None)
        );

        let mut param = Param::new(1, "count");
        param.set_constant(Some(Constant::null()));
        assert!(param.flags.contains(ParamFlags::HasDefault));
        param.set_constant(None);
        assert_eq!(
            (param.flags, param.constant.clone()),
            (ParamFlags::empty(), None)
        );

        let mut property = Property::default();
        property.set_constant(Some(Constant::new("x")));
        assert!(property.flags.contains(PropertyFlags::HasDefault));
        property.set_constant(None);
        assert_eq!(
            (property.flags, property.constant.clone()),
            (PropertyFlags::empty(), None)
        );
    }
}
