use crate::dotnet::signature::ElementType;

/// A compile time constant for a field, parameter or property (ECMA-335
/// II.22.9). [`value`](Self::value) is the raw little-endian blob;
/// [`decode`](Self::decode) turns it into a typed [`ConstantValue`], and
/// [`new`](Self::new) builds one from a Rust value. Set it on a field,
/// parameter or property with their `set_constant`, which keeps the
/// `HasDefault` flag in step.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct Constant {
    /// The constant's type; `Class` for `null`.
    pub element_type: ElementType,
    /// The value, little-endian; UTF-16 for strings.
    pub value: Vec<u8>,
}

impl Constant {
    /// Decodes the blob into a typed value, or `None` if the element type has no
    /// constant form or the blob is too short.
    ///
    /// A string holding an unpaired UTF-16 surrogate (valid in .NET, not in a
    /// Rust `String`) decodes with U+FFFD in its place; the exact code units
    /// stay in [`value`](Self::value).
    pub fn decode(&self) -> Option<ConstantValue> {
        let v = &self.value;
        let le = |n: usize| v.get(..n);
        Some(match self.element_type {
            ElementType::Boolean => ConstantValue::Bool(*v.first()? != 0),
            ElementType::Char => ConstantValue::Char(u16::from_le_bytes(le(2)?.try_into().ok()?)),
            ElementType::I1 => ConstantValue::I1(*v.first()? as i8),
            ElementType::U1 => ConstantValue::U1(*v.first()?),
            ElementType::I2 => ConstantValue::I2(i16::from_le_bytes(le(2)?.try_into().ok()?)),
            ElementType::U2 => ConstantValue::U2(u16::from_le_bytes(le(2)?.try_into().ok()?)),
            ElementType::I4 => ConstantValue::I4(i32::from_le_bytes(le(4)?.try_into().ok()?)),
            ElementType::U4 => ConstantValue::U4(u32::from_le_bytes(le(4)?.try_into().ok()?)),
            ElementType::I8 => ConstantValue::I8(i64::from_le_bytes(le(8)?.try_into().ok()?)),
            ElementType::U8 => ConstantValue::U8(u64::from_le_bytes(le(8)?.try_into().ok()?)),
            ElementType::R4 => ConstantValue::R4(f32::from_le_bytes(le(4)?.try_into().ok()?)),
            ElementType::R8 => ConstantValue::R8(f64::from_le_bytes(le(8)?.try_into().ok()?)),
            ElementType::String => {
                let units: Vec<u16> = v
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|c| u16::from_le_bytes(*c))
                    .collect();
                ConstantValue::String(String::from_utf16_lossy(&units))
            }
            ElementType::Class => ConstantValue::Null,
            _ => return None,
        })
    }

    /// The value as a signed integer, for bool/char/integer constants.
    pub fn as_i64(&self) -> Option<i64> {
        self.decode()?.as_i64()
    }

    /// The value as a string, for string constants.
    pub fn as_string(&self) -> Option<String> {
        match self.decode()? {
            ConstantValue::String(s) => Some(s),
            _ => None,
        }
    }
}

/// A decoded [`Constant`] value.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
#[cfg_attr(feature = "reflect", repr(C))]
pub enum ConstantValue {
    /// A `bool`.
    Bool(bool),
    /// A UTF-16 code unit (`System.Char`).
    Char(u16),
    /// An `sbyte`.
    I1(i8),
    /// A `byte`.
    U1(u8),
    /// A `short`.
    I2(i16),
    /// A `ushort`.
    U2(u16),
    /// An `int`.
    I4(i32),
    /// A `uint`.
    U4(u32),
    /// A `long`.
    I8(i64),
    /// A `ulong`.
    U8(u64),
    /// A `float`.
    R4(f32),
    /// A `double`.
    R8(f64),
    /// A `string`.
    String(String),
    /// A `null` reference constant (element type `Class`).
    Null,
}

impl ConstantValue {
    /// The value as a signed integer, for bool/char/integer values.
    pub fn as_i64(&self) -> Option<i64> {
        Some(match *self {
            Self::Bool(b) => b as i64,
            Self::Char(c) => c as i64,
            Self::I1(v) => v as i64,
            Self::U1(v) => v as i64,
            Self::I2(v) => v as i64,
            Self::U2(v) => v as i64,
            Self::I4(v) => v as i64,
            Self::U4(v) => v as i64,
            Self::I8(v) => v,
            Self::U8(v) => v as i64,
            _ => return None,
        })
    }

    /// The string, for a string value.
    pub fn as_string(&self) -> Option<&str> {
        match self {
            Self::String(s) => Some(s),
            _ => None,
        }
    }
}

impl std::fmt::Display for ConstantValue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Bool(v) => write!(f, "{v}"),
            Self::Char(v) => write!(f, "{v}"),
            Self::I1(v) => write!(f, "{v}"),
            Self::U1(v) => write!(f, "{v}"),
            Self::I2(v) => write!(f, "{v}"),
            Self::U2(v) => write!(f, "{v}"),
            Self::I4(v) => write!(f, "{v}"),
            Self::U4(v) => write!(f, "{v}"),
            Self::I8(v) => write!(f, "{v}"),
            Self::U8(v) => write!(f, "{v}"),
            Self::R4(v) => write!(f, "{v}"),
            Self::R8(v) => write!(f, "{v}"),
            Self::String(v) => write!(f, "{v:?}"),
            Self::Null => f.write_str("null"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn constant(element_type: ElementType, value: Vec<u8>) -> Constant {
        Constant {
            element_type,
            value,
        }
    }

    #[test]
    fn decodes_typed_values() {
        assert_eq!(
            constant(ElementType::I4, 42i32.to_le_bytes().to_vec()).decode(),
            Some(ConstantValue::I4(42))
        );
        assert_eq!(
            constant(ElementType::Boolean, vec![1]).decode(),
            Some(ConstantValue::Bool(true))
        );
        assert_eq!(
            constant(ElementType::R8, 1.5f64.to_le_bytes().to_vec()).decode(),
            Some(ConstantValue::R8(1.5))
        );
        assert_eq!(
            constant(ElementType::Class, vec![0, 0, 0, 0]).decode(),
            Some(ConstantValue::Null)
        );

        let utf16: Vec<u8> = "hi".encode_utf16().flat_map(u16::to_le_bytes).collect();
        let string = constant(ElementType::String, utf16);
        assert_eq!(string.decode(), Some(ConstantValue::String("hi".into())));
        assert_eq!(string.as_string().as_deref(), Some("hi"));

        // Accessor + Display parity with the old decoders.
        assert_eq!(
            constant(ElementType::I4, 42i32.to_le_bytes().to_vec()).as_i64(),
            Some(42)
        );
        assert_eq!(ConstantValue::I4(42).to_string(), "42");
        assert_eq!(ConstantValue::Bool(false).to_string(), "false");
        assert_eq!(ConstantValue::Null.to_string(), "null");

        // Too-short blobs and non-constant element types decode to None.
        assert_eq!(constant(ElementType::I4, vec![1, 2]).decode(), None);
        assert_eq!(constant(ElementType::Void, vec![]).decode(), None);
    }

    #[test]
    fn unpaired_surrogates_still_decode() {
        // "a", a lone high surrogate, "b": valid in .NET, not in UTF-8.
        let units = [0x61u16, 0xD800, 0x62];
        let blob = units.iter().flat_map(|u| u.to_le_bytes()).collect();
        assert_eq!(
            constant(ElementType::String, blob).decode(),
            Some(ConstantValue::String("a\u{FFFD}b".into()))
        );
    }
}
