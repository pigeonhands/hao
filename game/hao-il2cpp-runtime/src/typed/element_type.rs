//! Managed element types (`Il2CppTypeEnum`).

/// Managed element types (`Il2CppTypeEnum`).
pub mod element {
    /// `void`, only as a return type.
    pub const VOID: i32 = 0x01;
    /// `bool`.
    pub const BOOLEAN: i32 = 0x02;
    /// `char`, a UTF-16 code unit.
    pub const CHAR: i32 = 0x03;
    /// `sbyte`.
    pub const I1: i32 = 0x04;
    /// `byte`.
    pub const U1: i32 = 0x05;
    /// `short`.
    pub const I2: i32 = 0x06;
    /// `ushort`.
    pub const U2: i32 = 0x07;
    /// `int`.
    pub const I4: i32 = 0x08;
    /// `uint`.
    pub const U4: i32 = 0x09;
    /// `long`.
    pub const I8: i32 = 0x0A;
    /// `ulong`.
    pub const U8: i32 = 0x0B;
    /// `float`.
    pub const R4: i32 = 0x0C;
    /// `double`.
    pub const R8: i32 = 0x0D;
    /// `string` (`System.String`).
    pub const STRING: i32 = 0x0E;
    /// An unmanaged pointer, e.g. `int*`.
    pub const PTR: i32 = 0x0F;
    /// A struct or enum (enums are reported by their underlying integer in [`TypeInfo::element`](crate::typed::TypeInfo::element)).
    pub const VALUETYPE: i32 = 0x11;
    /// A reference type other than `string` and `object`.
    pub const CLASS: i32 = 0x12;
    /// A type parameter of the enclosing generic class, e.g. `T` in `List<T>`.
    pub const VAR: i32 = 0x13;
    /// A multi-dimensional array, e.g. `int[,]`.
    pub const ARRAY: i32 = 0x14;
    /// A constructed generic type, e.g. `List<int>`.
    pub const GENERICINST: i32 = 0x15;
    /// `nint` (`System.IntPtr`).
    pub const I: i32 = 0x18;
    /// `nuint` (`System.UIntPtr`).
    pub const U: i32 = 0x19;
    /// A function pointer, e.g. `delegate*<int, void>`.
    pub const FNPTR: i32 = 0x1B;
    /// `object` (`System.Object`).
    pub const OBJECT: i32 = 0x1C;
    /// A single-dimensional, zero-based array, e.g. `int[]`.
    pub const SZARRAY: i32 = 0x1D;
    /// A type parameter of a generic method, e.g. `T` in `Get<T>()`.
    pub const MVAR: i32 = 0x1E;
}

/// The managed element type of a field, parameter, or return value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ElementType {
    /// `void`.
    Void,
    /// `bool`.
    Boolean,
    /// `char`.
    Char,
    /// `sbyte`.
    I1,
    /// `byte`.
    U1,
    /// `short`.
    I2,
    /// `ushort`.
    U2,
    /// `int`.
    I4,
    /// `uint`.
    U4,
    /// `long`.
    I8,
    /// `ulong`.
    U8,
    /// `float`.
    R4,
    /// `double`.
    R8,
    /// `string`.
    String,
    /// An unmanaged pointer.
    Ptr,
    /// A struct or enum.
    ValueType,
    /// A reference type other than `string` and `object`.
    Class,
    /// A generic class's type parameter.
    Var,
    /// A multi-dimensional array.
    Array,
    /// A constructed generic type, e.g. `List<int>`.
    GenericInst,
    /// `nint`.
    I,
    /// `nuint`.
    U,
    /// `object`.
    Object,
    /// A single-dimensional array, e.g. `int[]`.
    SzArray,
    /// A generic method's type parameter.
    MVar,
    /// Any other `Il2CppTypeEnum` value, kept as is.
    Unknown(i32),
}

impl ElementType {
    /// Whether this is `float` or `double`, passed in floating-point registers.
    pub fn is_float(self) -> bool {
        matches!(self, Self::R4 | Self::R8)
    }

    /// Whether this is passed as an integer: `bool`, `char` and every integer
    /// type, including `nint`/`nuint`.
    pub fn is_integer(self) -> bool {
        matches!(
            self,
            Self::Boolean
                | Self::Char
                | Self::I1
                | Self::U1
                | Self::I2
                | Self::U2
                | Self::I4
                | Self::U4
                | Self::I8
                | Self::U8
                | Self::I
                | Self::U
        )
    }

    /// Whether a value of this type is an object pointer (string, class,
    /// object, array or generic instance). A generic instance can also be a
    /// struct; check [`TypeInfo::value_type`](crate::typed::TypeInfo::value_type) for that.
    pub fn is_reference(self) -> bool {
        matches!(
            self,
            Self::String
                | Self::Class
                | Self::Object
                | Self::GenericInst
                | Self::Array
                | Self::SzArray
        )
    }

    /// The `Il2CppTypeEnum` value, one of the [`element`] constants.
    pub fn raw(self) -> i32 {
        match self {
            Self::Void => element::VOID,
            Self::Boolean => element::BOOLEAN,
            Self::Char => element::CHAR,
            Self::I1 => element::I1,
            Self::U1 => element::U1,
            Self::I2 => element::I2,
            Self::U2 => element::U2,
            Self::I4 => element::I4,
            Self::U4 => element::U4,
            Self::I8 => element::I8,
            Self::U8 => element::U8,
            Self::R4 => element::R4,
            Self::R8 => element::R8,
            Self::String => element::STRING,
            Self::Ptr => element::PTR,
            Self::ValueType => element::VALUETYPE,
            Self::Class => element::CLASS,
            Self::Var => element::VAR,
            Self::Array => element::ARRAY,
            Self::GenericInst => element::GENERICINST,
            Self::I => element::I,
            Self::U => element::U,
            Self::Object => element::OBJECT,
            Self::SzArray => element::SZARRAY,
            Self::MVar => element::MVAR,
            Self::Unknown(v) => v,
        }
    }
}

impl From<i32> for ElementType {
    fn from(v: i32) -> Self {
        match v {
            element::VOID => Self::Void,
            element::BOOLEAN => Self::Boolean,
            element::CHAR => Self::Char,
            element::I1 => Self::I1,
            element::U1 => Self::U1,
            element::I2 => Self::I2,
            element::U2 => Self::U2,
            element::I4 => Self::I4,
            element::U4 => Self::U4,
            element::I8 => Self::I8,
            element::U8 => Self::U8,
            element::R4 => Self::R4,
            element::R8 => Self::R8,
            element::STRING => Self::String,
            element::PTR => Self::Ptr,
            element::VALUETYPE => Self::ValueType,
            element::CLASS => Self::Class,
            element::VAR => Self::Var,
            element::ARRAY => Self::Array,
            element::GENERICINST => Self::GenericInst,
            element::I => Self::I,
            element::U => Self::U,
            element::OBJECT => Self::Object,
            element::SZARRAY => Self::SzArray,
            element::MVAR => Self::MVar,
            other => Self::Unknown(other),
        }
    }
}

impl std::fmt::Display for ElementType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Void => f.write_str("void"),
            Self::Boolean => f.write_str("bool"),
            Self::Char => f.write_str("char"),
            Self::I1 => f.write_str("i8"),
            Self::U1 => f.write_str("u8"),
            Self::I2 => f.write_str("i16"),
            Self::U2 => f.write_str("u16"),
            Self::I4 => f.write_str("i32"),
            Self::U4 => f.write_str("u32"),
            Self::I8 => f.write_str("i64"),
            Self::U8 => f.write_str("u64"),
            Self::R4 => f.write_str("f32"),
            Self::R8 => f.write_str("f64"),
            Self::String => f.write_str("string"),
            Self::Ptr => f.write_str("ptr"),
            Self::ValueType => f.write_str("valuetype"),
            Self::Class => f.write_str("class"),
            Self::Var => f.write_str("var"),
            Self::Array => f.write_str("array"),
            Self::GenericInst => f.write_str("generic"),
            Self::I => f.write_str("nint"),
            Self::U => f.write_str("nuint"),
            Self::Object => f.write_str("object"),
            Self::SzArray => f.write_str("szarray"),
            Self::MVar => f.write_str("mvar"),
            Self::Unknown(v) => write!(f, "unknown(0x{v:02X})"),
        }
    }
}
