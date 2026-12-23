//! Type and method signatures (ECMA-335 II.23.2).
//!
//! A [`TypeSig`] is a type as used by a member: `int`, `string[]`,
//! `List<T>`, `ref Point`. A [`MethodSig`] is a method's return and parameter
//! types plus its calling convention, and [`FieldSig`]/[`PropertySig`] the
//! same for fields and properties. They are decoded from (and encoded back to)
//! the metadata's signature blobs when a module is loaded and written.
//!
//! # What encoding normalizes
//!
//! A signature holds what a blob means, not its bytes, so a few encodings
//! that mean the same thing are written back in one form:
//!
//! - Counts and tokens are written in their shortest compressed form.
//! - A method signature keeps every high bit of its header byte in
//!   [`MethodSig::flags`], except that [`SignatureFlags::GENERIC`] is written
//!   to agree with [`MethodSig::generic_param_count`].
//! - A vararg sentinel is written only when [`MethodSig::varargs`] isn't
//!   empty; one with no types after it is dropped.
//! - Field, local variable and generic method instantiation signatures are
//!   written with a bare kind byte, and a property signature with only its
//!   `HAS_THIS` bit: other header bits, which ECMA-335 doesn't define for
//!   these kinds, are dropped.
//!
//! Built-in types are constants or [`PrimitiveType`]s; named types are
//! [`TypeDefOrRef`] handles from the module the signature is used in:
//!
//! ```
//! use hao::dotnet::entries::well_known::SystemCollectionsGenericType;
//! use hao::prelude::*;
//!
//! let mut module = Module::new("Demo", ModuleKind::Dll, TargetRuntime::NetCore(9));
//! let list = module.corlib_type(SystemCollectionsGenericType::List_1).unwrap();
//!
//! // static List<string> Split(string text, char[] separators)
//! let sig = MethodSig::new_static(
//!     TypeSig::generic_class(list, vec![TypeSig::STRING]),
//!     vec![TypeSig::STRING, TypeSig::sz_array(TypeSig::CHAR)],
//! );
//! assert_eq!(sig.params.len(), 2);
//! ```

mod compare;
mod reader;
mod well_known;
mod writer;

pub use compare::SigComparer;

pub use reader::StandAloneSig;
pub(crate) use reader::{decode_compressed_u32, SignatureReader, TokenResolver};
pub(crate) use writer::{encode_compressed_u32, SignatureWriter, TokenEncoder};

use bitflags::bitflags;
use strum::{EnumString, FromRepr, IntoStaticStr};

use crate::dotnet::entries::TypeDefOrRef;

/// An `ELEMENT_TYPE_*` byte: the tag at the start of each type in a signature
/// blob (ECMA-335 II.23.1.16).
///
/// This is the raw encoding; parsed signatures use [`TypeSig`] instead.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, FromRepr)]
#[repr(u8)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub enum ElementType {
    /// Marks the end of a list; not a type.
    End = 0x00,
    /// `void`.
    Void = 0x01,
    /// `bool`.
    Boolean = 0x02,
    /// `char`, a UTF-16 code unit.
    Char = 0x03,
    /// `sbyte`.
    I1 = 0x04,
    /// `byte`.
    U1 = 0x05,
    /// `short`.
    I2 = 0x06,
    /// `ushort`.
    U2 = 0x07,
    /// `int`.
    I4 = 0x08,
    /// `uint`.
    U4 = 0x09,
    /// `long`.
    I8 = 0x0A,
    /// `ulong`.
    U8 = 0x0B,
    /// `float`.
    R4 = 0x0C,
    /// `double`.
    R8 = 0x0D,
    /// `string`.
    String = 0x0E,
    /// An unmanaged pointer, `T*`; followed by `T`.
    Ptr = 0x0F,
    /// A managed reference, `ref T`; followed by `T`.
    ByRef = 0x10,
    /// A value type; followed by its `TypeDefOrRef` token.
    ValueType = 0x11,
    /// A reference type; followed by its `TypeDefOrRef` token.
    Class = 0x12,
    /// A generic parameter of the enclosing type (`!0`); followed by its index.
    Var = 0x13,
    /// A multi-dimensional or non-zero-based array, `T[,]`; followed by `T` and the shape.
    Array = 0x14,
    /// A generic instance, `G<A, B>`; followed by `G` and the arguments.
    GenericInst = 0x15,
    /// `System.TypedReference`.
    TypedByRef = 0x16,
    /// `nint` (`System.IntPtr`).
    I = 0x18,
    /// `nuint` (`System.UIntPtr`).
    U = 0x19,
    /// A function pointer, `delegate*<...>`; followed by a method signature.
    FnPtr = 0x1B,
    /// `object`.
    Object = 0x1C,
    /// A single-dimension, zero-based array, `T[]`; followed by `T`.
    SzArray = 0x1D,
    /// A generic parameter of the enclosing method (`!!0`); followed by its index.
    MVar = 0x1E,
    /// A required custom modifier, `modreq(M)`; followed by `M` and the modified type.
    CModReqd = 0x1F,
    /// An optional custom modifier, `modopt(M)`; followed by `M` and the modified type.
    CModOpt = 0x20,
    /// Runtime-internal type; never in a file.
    Internal = 0x21,
    /// Marks where the variable arguments start in a vararg call site.
    Sentinel = 0x41,
    /// Marks a local as `pinned` (`fixed` in C#); followed by its type.
    Pinned = 0x45,
}

/// The built-in types that signatures encode with their own element type
/// rather than a type token. `IntoStaticStr`/[`keyword`](Self::keyword) yields the C#
/// keyword (`to_string`); the BCL simple name (`Int32`, `IntPtr`, …) is an extra
/// parse alias so [`from_clr_name`](Self::from_clr_name) maps `System.*` names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, FromRepr, IntoStaticStr, EnumString)]
#[repr(u8)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub enum PrimitiveType {
    /// `void`, `System.Void`.
    #[strum(to_string = "void", serialize = "Void")]
    Void = 0x01,
    /// `bool`, `System.Boolean`.
    #[strum(to_string = "bool", serialize = "Boolean")]
    Boolean = 0x02,
    /// `char`, `System.Char`.
    #[strum(to_string = "char", serialize = "Char")]
    Char = 0x03,
    /// `sbyte`, `System.SByte`.
    #[strum(to_string = "sbyte", serialize = "SByte")]
    I1 = 0x04,
    /// `byte`, `System.Byte`.
    #[strum(to_string = "byte", serialize = "Byte")]
    U1 = 0x05,
    /// `short`, `System.Int16`.
    #[strum(to_string = "short", serialize = "Int16")]
    I2 = 0x06,
    /// `ushort`, `System.UInt16`.
    #[strum(to_string = "ushort", serialize = "UInt16")]
    U2 = 0x07,
    /// `int`, `System.Int32`.
    #[strum(to_string = "int", serialize = "Int32")]
    I4 = 0x08,
    /// `uint`, `System.UInt32`.
    #[strum(to_string = "uint", serialize = "UInt32")]
    U4 = 0x09,
    /// `long`, `System.Int64`.
    #[strum(to_string = "long", serialize = "Int64")]
    I8 = 0x0A,
    /// `ulong`, `System.UInt64`.
    #[strum(to_string = "ulong", serialize = "UInt64")]
    U8 = 0x0B,
    /// `float`, `System.Single`.
    #[strum(to_string = "float", serialize = "Single")]
    R4 = 0x0C,
    /// `double`, `System.Double`.
    #[strum(to_string = "double", serialize = "Double")]
    R8 = 0x0D,
    /// `string`, `System.String`.
    #[strum(to_string = "string", serialize = "String")]
    String = 0x0E,
    /// `System.TypedReference`, the type of `__makeref` results.
    #[strum(to_string = "TypedReference")]
    TypedByRef = 0x16,
    /// `nint`, `System.IntPtr`.
    #[strum(to_string = "nint", serialize = "IntPtr")]
    I = 0x18,
    /// `nuint`, `System.UIntPtr`.
    #[strum(to_string = "nuint", serialize = "UIntPtr")]
    U = 0x19,
    /// `object`, `System.Object`.
    #[strum(to_string = "object", serialize = "Object")]
    Object = 0x1C,
}

impl PrimitiveType {
    /// The C# keyword, e.g. `"int"` for [`I4`](Self::I4).
    pub fn keyword(self) -> &'static str {
        self.into()
    }

    /// Resolves a BCL simple type name (`Int32`, `IntPtr`, `Object`, …) to its
    /// primitive. The C# keyword (`int`) also parses.
    pub fn from_clr_name(name: &str) -> Option<Self> {
        name.parse().ok()
    }

    /// The BCL simple type name in `System`, e.g. `"Int32"` for
    /// [`I4`](Self::I4): the inverse of [`from_clr_name`](Self::from_clr_name).
    /// `None` for `void`, which names no type.
    pub fn clr_name(self) -> Option<&'static str> {
        Some(match self {
            Self::Void => return None,
            Self::Boolean => "Boolean",
            Self::Char => "Char",
            Self::I1 => "SByte",
            Self::U1 => "Byte",
            Self::I2 => "Int16",
            Self::U2 => "UInt16",
            Self::I4 => "Int32",
            Self::U4 => "UInt32",
            Self::I8 => "Int64",
            Self::U8 => "UInt64",
            Self::R4 => "Single",
            Self::R8 => "Double",
            Self::String => "String",
            Self::TypedByRef => "TypedReference",
            Self::I => "IntPtr",
            Self::U => "UIntPtr",
            Self::Object => "Object",
        })
    }

    /// Size in bytes for fixed size value types.
    pub fn size(self) -> Option<usize> {
        match self {
            Self::Boolean | Self::I1 | Self::U1 => Some(1),
            Self::Char | Self::I2 | Self::U2 => Some(2),
            Self::I4 | Self::U4 | Self::R4 => Some(4),
            Self::I8 | Self::U8 | Self::R8 => Some(8),
            _ => None,
        }
    }
}

/// The dimensions of a [`TypeSig::Array`]: its rank and, optionally, the size
/// and lower bound of the leading dimensions.
///
/// `int[,]` is rank 2 with no sizes or bounds. Sizes and bounds may cover fewer
/// dimensions than the rank; the rest are unspecified.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct ArrayShape {
    /// Number of dimensions.
    pub rank: u32,
    /// Sizes of the first `sizes.len()` dimensions.
    pub sizes: Vec<u32>,
    /// Lower bounds of the first `lo_bounds.len()` dimensions (C# arrays use 0).
    pub lo_bounds: Vec<i32>,
}

/// A type as it appears in a signature: a parameter, return, field, local or
/// generic argument type.
///
/// Named types are [`TypeDefOrRef`] handles into a module, so a `TypeSig` built
/// for one module should not be used in another without importing it.
///
/// ```
/// use hao::dotnet::signature::{PrimitiveType, TypeSig};
///
/// // int[]
/// let ints = TypeSig::sz_array(TypeSig::INT32);
/// // byte*
/// let bytes = TypeSig::ptr(TypeSig::Primitive(PrimitiveType::U1));
/// // ref int
/// let by_ref = TypeSig::ByRef(Box::new(TypeSig::INT32));
///
/// assert_eq!(ints, TypeSig::SzArray(Box::new(TypeSig::INT32)));
/// assert!(!bytes.is_void() && by_ref.type_def_or_ref().is_none());
/// ```
///
/// Class and value types need a type from the module, e.g. from
/// [`Module::corlib_type`](crate::Module::corlib_type) or
/// [`Module::import_type_from`](crate::Module::import_type_from), then
/// [`TypeSig::class`] or [`TypeSig::generic_class`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
#[cfg_attr(feature = "reflect", repr(C))]
pub enum TypeSig {
    /// A built-in type: `int`, `string`, `object`, ...
    Primitive(PrimitiveType),
    /// A struct or enum (`valuetype` in ILAsm).
    ValueType(TypeDefOrRef),
    /// A class, interface or delegate (`class` in ILAsm).
    Class(TypeDefOrRef),
    /// An unmanaged pointer, `T*`.
    Ptr(Box<TypeSig>),
    /// A managed reference, `ref T` / `out T` / `in T`.
    ByRef(Box<TypeSig>),
    /// A pinned local (`fixed` in C#), which the GC will not move. Only valid on
    /// locals.
    Pinned(Box<TypeSig>),
    /// A single-dimension, zero-based array, `T[]`.
    SzArray(Box<TypeSig>),
    /// Any other array, e.g. `T[,]`: see [`ArrayShape`].
    Array {
        /// The element type.
        element: Box<TypeSig>,
        /// The rank, sizes and lower bounds, boxed to keep `TypeSig` small.
        shape: Box<ArrayShape>,
    },
    /// A generic type with arguments, e.g. `List<int>`.
    GenericInst {
        /// The open generic type, a [`Class`](Self::Class) or
        /// [`ValueType`](Self::ValueType) of e.g. ``List`1``.
        generic: Box<TypeSig>,
        /// The type arguments, one per generic parameter.
        args: Vec<TypeSig>,
    },
    /// Generic parameter of the enclosing type.
    Var(u32),
    /// Generic parameter of the enclosing method.
    MVar(u32),
    /// A function pointer, `delegate*<...>`, with its signature.
    FnPtr(Box<MethodSig>),
    /// A type with a custom modifier, `modreq(M) T` or `modopt(M) T`. C# emits
    /// these for e.g. `in` parameters, `volatile` fields and `init` setters.
    Modified {
        /// `true` for `modreq` (callers must understand it), `false` for `modopt`.
        required: bool,
        /// The modifier type, e.g. `System.Runtime.CompilerServices.IsVolatile`.
        modifier: TypeDefOrRef,
        /// The modified type.
        ty: Box<TypeSig>,
    },
}

impl Default for TypeSig {
    fn default() -> Self {
        Self::Primitive(PrimitiveType::Void)
    }
}

impl TypeSig {
    /// `void`.
    pub const VOID: Self = Self::Primitive(PrimitiveType::Void);
    /// `bool`.
    pub const BOOL: Self = Self::Primitive(PrimitiveType::Boolean);
    /// `char`.
    pub const CHAR: Self = Self::Primitive(PrimitiveType::Char);
    /// `byte` (`System.Byte`), the unsigned 8-bit integer.
    pub const U1: Self = Self::Primitive(PrimitiveType::U1);
    /// `byte`; an alias for [`U1`](Self::U1) that reads as the BCL name.
    pub const BYTE: Self = Self::U1;
    /// `int`.
    pub const INT32: Self = Self::Primitive(PrimitiveType::I4);
    /// `uint` (`System.UInt32`).
    pub const UINT32: Self = Self::Primitive(PrimitiveType::U4);
    /// `long`.
    pub const INT64: Self = Self::Primitive(PrimitiveType::I8);
    /// `float` (`System.Single`), the 32-bit IEEE float.
    pub const FLOAT32: Self = Self::Primitive(PrimitiveType::R4);
    /// `double`.
    pub const FLOAT64: Self = Self::Primitive(PrimitiveType::R8);
    /// `string`.
    pub const STRING: Self = Self::Primitive(PrimitiveType::String);
    /// `object`.
    pub const OBJECT: Self = Self::Primitive(PrimitiveType::Object);
    /// `nint` / `System.IntPtr`.
    pub const NATIVE_INT: Self = Self::Primitive(PrimitiveType::I);
    /// `sbyte` (`System.SByte`), the signed 8-bit integer.
    pub const SBYTE: Self = Self::Primitive(PrimitiveType::I1);
    /// `short` (`System.Int16`).
    pub const INT16: Self = Self::Primitive(PrimitiveType::I2);
    /// `ushort` (`System.UInt16`).
    pub const UINT16: Self = Self::Primitive(PrimitiveType::U2);
    /// `ulong` (`System.UInt64`).
    pub const UINT64: Self = Self::Primitive(PrimitiveType::U8);
    /// `nuint` / `System.UIntPtr`.
    pub const NATIVE_UINT: Self = Self::Primitive(PrimitiveType::U);
    /// `System.TypedReference`.
    pub const TYPED_REFERENCE: Self = Self::Primitive(PrimitiveType::TypedByRef);

    /// A reference type: a class, interface or delegate.
    pub fn class(ty: TypeDefOrRef) -> Self {
        Self::Class(ty)
    }

    /// A value type: a struct or enum.
    pub fn value_type(ty: TypeDefOrRef) -> Self {
        Self::ValueType(ty)
    }

    /// `ty<args...>` for a generic class, e.g. `IEnumerable<int>`.
    pub fn generic_class(ty: TypeDefOrRef, args: Vec<TypeSig>) -> Self {
        Self::GenericInst {
            generic: Box::new(Self::Class(ty)),
            args,
        }
    }

    /// `valuetype ty<args...>` for a generic struct, e.g. `List<int>.Enumerator`
    /// or `KeyValuePair<string, int>`.
    pub fn generic_value_type(ty: TypeDefOrRef, args: Vec<TypeSig>) -> Self {
        Self::GenericInst {
            generic: Box::new(Self::ValueType(ty)),
            args,
        }
    }

    /// An unmanaged pointer, `element*`.
    pub fn ptr(element: TypeSig) -> Self {
        Self::Ptr(Box::new(element))
    }

    /// A managed reference, `ref element` (also `in` / `out`).
    pub fn by_ref(element: TypeSig) -> Self {
        Self::ByRef(Box::new(element))
    }

    /// A pinned local, `element` that the GC will not move. Only valid on a
    /// local's type.
    pub fn pinned(element: TypeSig) -> Self {
        Self::Pinned(Box::new(element))
    }

    /// A single-dimension, zero-based array, `element[]`.
    pub fn sz_array(element: TypeSig) -> Self {
        Self::SzArray(Box::new(element))
    }

    /// Any other array, e.g. `element[,]` with a rank-2 `shape`.
    ///
    /// ```
    /// use hao::dotnet::signature::{ArrayShape, TypeSig};
    ///
    /// let grid = TypeSig::array(TypeSig::INT32, ArrayShape { rank: 2, ..Default::default() });
    /// assert!(matches!(grid, TypeSig::Array { ref shape, .. } if shape.rank == 2));
    /// ```
    pub fn array(element: TypeSig, shape: ArrayShape) -> Self {
        Self::Array {
            element: Box::new(element),
            shape: Box::new(shape),
        }
    }

    /// `byte[]`, the single-dimension array of [`U1`](Self::U1).
    pub fn byte_array() -> Self {
        Self::sz_array(Self::U1)
    }

    /// Whether this is `void`, e.g. a method that returns nothing. Custom
    /// modifiers are looked through, so `modreq(IsExternalInit) void` (an
    /// `init` setter's return) is `void` too.
    pub fn is_void(&self) -> bool {
        matches!(self.unmodified(), Self::Primitive(PrimitiveType::Void))
    }

    /// Whether a value of this type is a reference to an object: a class,
    /// interface, delegate, `string`, `object` or array, or a generic
    /// instance of one. Custom modifiers are looked through.
    ///
    /// `false` for a generic parameter (`!n`, `!!n`), which is a reference
    /// only where it stands for one:
    /// [`instantiate`](Self::instantiate) the signature first. `false` too
    /// for `ref T` and `T*`, which are addresses, not objects.
    ///
    /// ```
    /// use hao::prelude::*;
    ///
    /// assert!(TypeSig::STRING.is_reference());
    /// assert!(TypeSig::sz_array(TypeSig::INT32).is_reference());
    /// assert!(!TypeSig::INT32.is_reference());
    /// assert!(!TypeSig::by_ref(TypeSig::STRING).is_reference());
    ///
    /// let parameter = TypeSig::Var(0);
    /// assert!(!parameter.is_reference());
    /// assert!(parameter.instantiate(&[TypeSig::STRING], &[]).is_reference());
    /// ```
    pub fn is_reference(&self) -> bool {
        match self.unmodified() {
            Self::Primitive(primitive) => {
                matches!(primitive, PrimitiveType::String | PrimitiveType::Object)
            }
            Self::Class(_) | Self::SzArray(_) | Self::Array { .. } => true,
            Self::GenericInst { generic, .. } => generic.is_reference(),
            Self::ValueType(_)
            | Self::Ptr(_)
            | Self::ByRef(_)
            | Self::Var(_)
            | Self::MVar(_)
            | Self::FnPtr(_) => false,
            Self::Modified { .. } | Self::Pinned(_) => {
                unreachable!("`unmodified` removes modifiers and `pinned`")
            }
        }
    }

    /// The type with any custom modifiers and `pinned` removed.
    pub fn unmodified(&self) -> &TypeSig {
        match self {
            Self::Modified { ty, .. } | Self::Pinned(ty) => ty.unmodified(),
            t => t,
        }
    }

    /// This signature with each generic parameter replaced by its argument:
    /// `!n` (of the enclosing type) by `type_args[n]` and `!!n` (of the
    /// enclosing method) by `method_args[n]`. A parameter with no argument
    /// given stays as it is.
    ///
    /// ```
    /// use hao::prelude::*;
    /// // `List<!!0>[]` in a method instantiated with `int`.
    /// let open = TypeSig::SzArray(Box::new(TypeSig::MVar(0)));
    /// let closed = open.instantiate(&[], &[TypeSig::INT32]);
    /// assert_eq!(closed, TypeSig::SzArray(Box::new(TypeSig::INT32)));
    /// assert_eq!(TypeSig::Var(1).instantiate(&[TypeSig::INT32], &[]), TypeSig::Var(1));
    /// ```
    pub fn instantiate(&self, type_args: &[TypeSig], method_args: &[TypeSig]) -> TypeSig {
        let each = |sig: &TypeSig| sig.instantiate(type_args, method_args);
        match self {
            Self::Var(n) => type_args.get(*n as usize).cloned().unwrap_or(Self::Var(*n)),
            Self::MVar(n) => method_args
                .get(*n as usize)
                .cloned()
                .unwrap_or(Self::MVar(*n)),
            Self::Ptr(t) => Self::Ptr(Box::new(each(t))),
            Self::ByRef(t) => Self::ByRef(Box::new(each(t))),
            Self::Pinned(t) => Self::Pinned(Box::new(each(t))),
            Self::SzArray(t) => Self::SzArray(Box::new(each(t))),
            Self::Array { element, shape } => Self::Array {
                element: Box::new(each(element)),
                shape: shape.clone(),
            },
            Self::GenericInst { generic, args } => Self::GenericInst {
                generic: generic.clone(),
                args: args.iter().map(each).collect(),
            },
            Self::FnPtr(sig) => {
                let mut sig = (**sig).clone();
                sig.ret = each(&sig.ret);
                sig.params = sig.params.iter().map(each).collect();
                sig.varargs = sig.varargs.iter().map(each).collect();
                Self::FnPtr(Box::new(sig))
            }
            Self::Modified {
                required,
                modifier,
                ty,
            } => Self::Modified {
                required: *required,
                modifier: modifier.clone(),
                ty: Box::new(each(ty)),
            },
            Self::Primitive(_) | Self::ValueType(_) | Self::Class(_) => self.clone(),
        }
    }

    /// Whether this signature mentions a generic parameter (`!n` or `!!n`),
    /// so it means a different type in each instantiation.
    pub fn is_open(&self) -> bool {
        match self {
            Self::Var(_) | Self::MVar(_) => true,
            Self::Ptr(t) | Self::ByRef(t) | Self::Pinned(t) | Self::SzArray(t) => t.is_open(),
            Self::Array { element, .. } => element.is_open(),
            Self::GenericInst { args, .. } => args.iter().any(TypeSig::is_open),
            Self::FnPtr(sig) => {
                sig.ret.is_open()
                    || sig.params.iter().any(TypeSig::is_open)
                    || sig.varargs.iter().any(TypeSig::is_open)
            }
            Self::Modified { ty, .. } => ty.is_open(),
            Self::Primitive(_) | Self::ValueType(_) | Self::Class(_) => false,
        }
    }

    /// The signature of the type a type token names: a `System` primitive as
    /// its [`Primitive`](Self::Primitive), a generic instantiation or other
    /// constructed type as the signature it stands for, a value type as
    /// [`ValueType`](Self::ValueType) and anything else as
    /// [`Class`](Self::Class). A type of an assembly that isn't loaded is a
    /// value type when the well-known catalog says so.
    ///
    /// ```
    /// use hao::prelude::*;
    /// use hao::prelude::well_known::SystemType;
    /// let mut module = Module::new("Demo", ModuleKind::Dll, TargetRuntime::NetCore(9));
    /// let int = module.corlib_type(SystemType::Int32).unwrap();
    /// assert_eq!(TypeSig::of_type(&int), TypeSig::INT32);
    /// let uri = module.corlib_type(SystemType::Uri).unwrap();
    /// assert!(matches!(TypeSig::of_type(&uri), TypeSig::Class(_)));
    /// ```
    pub fn of_type(ty: &TypeDefOrRef) -> TypeSig {
        use crate::prelude::well_known::{TypeName, WellKnown};
        let value_type = match ty {
            TypeDefOrRef::TypeSpec(spec) => return spec.get().signature.clone(),
            TypeDefOrRef::TypeDef(def) => def.get().is_value_type(),
            TypeDefOrRef::TypeRef(_) => {
                if let Some(WellKnown::System(_)) = ty.well_known() {
                    if let Some(primitive) = PrimitiveType::from_clr_name(&ty.name()) {
                        return TypeSig::Primitive(primitive);
                    }
                }
                match ty.resolve() {
                    Some(def) => def.get().is_value_type(),
                    None => ty.well_known().is_some_and(|known| known.is_value_type()),
                }
            }
        };
        if value_type {
            TypeSig::ValueType(ty.clone())
        } else {
            TypeSig::Class(ty.clone())
        }
    }

    /// The [`TypeDefOrRef`] for class / valuetype signatures.
    pub fn type_def_or_ref(&self) -> Option<&TypeDefOrRef> {
        match self.unmodified() {
            Self::ValueType(t) | Self::Class(t) => Some(t),
            Self::GenericInst { generic, .. } => generic.type_def_or_ref(),
            _ => None,
        }
    }
}

/// The kind of a signature blob, from the low 4 bits of its first byte
/// (ECMA-335 II.23.2.1-3). For method signatures this is the calling
/// convention; the other values mark field, local, property and generic
/// instance signatures.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, FromRepr)]
#[repr(u8)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub enum CallingConvention {
    #[default]
    /// A managed method: the normal convention.
    Default = 0x0,
    /// Native `cdecl`: the caller cleans the stack. Used by `calli` and P/Invoke.
    C = 0x1,
    /// Native `stdcall`: the callee cleans the stack (the Win32 API convention).
    StdCall = 0x2,
    /// Native C++ `thiscall`: `this` is passed in a register.
    ThisCall = 0x3,
    /// Native `fastcall`: the first arguments are passed in registers.
    FastCall = 0x4,
    /// A managed method with variable arguments (`__arglist`).
    VarArg = 0x5,
    /// A field signature.
    Field = 0x6,
    /// A method body's local variable signature.
    LocalSig = 0x7,
    /// A property signature.
    Property = 0x8,
    /// A native call whose convention is given by `CallConv*` modifiers on the
    /// return type (C# `delegate* unmanaged[...]`).
    Unmanaged = 0x9,
    /// A generic method instantiation (`MethodSpec`) signature.
    GenericInst = 0xA,
    /// A native vararg call. Rarely used.
    NativeVarArg = 0xB,
}

bitflags! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
    #[cfg_attr(feature = "reflect", derive(facet::Facet), facet(opaque))]
    /// The high bits of a signature's first byte.
    pub struct SignatureFlags: u8 {
        /// The method has generic parameters; see
        /// [`MethodSig::generic_param_count`].
        const GENERIC = 0x10;
        /// An instance method or property: it takes a hidden `this`.
        const HAS_THIS = 0x20;
        /// `this` is listed as the first parameter rather than implied. Used with
        /// `HAS_THIS`, mostly by function pointers.
        const EXPLICIT_THIS = 0x40;
    }
}

/// A method's signature: return type, parameter types, and calling convention.
///
/// It identifies a method alongside its name, so a reference to another
/// assembly's method must use the exact signature it was declared with.
///
/// ```
/// use hao::dotnet::signature::{MethodSig, TypeSig};
///
/// // static int Add(int, int)
/// let add = MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32, TypeSig::INT32]);
/// assert!(!add.has_this());
///
/// // instance string ToString()
/// let to_string = MethodSig::new_instance(TypeSig::STRING, vec![]);
/// assert!(to_string.has_this());
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct MethodSig {
    /// How it is called: [`Default`](CallingConvention::Default) for managed
    /// methods.
    pub calling_convention: CallingConvention,
    /// Whether it is an instance method and/or generic. Every high bit of the
    /// header byte is kept, named or not; `GENERIC` is rewritten on encoding to
    /// agree with [`generic_param_count`](Self::generic_param_count).
    pub flags: SignatureFlags,
    /// Number of generic parameters, used with [`SignatureFlags::GENERIC`].
    pub generic_param_count: u32,
    /// The return type; [`TypeSig::VOID`] for none.
    pub ret: TypeSig,
    /// Parameter types, not counting `this`.
    pub params: Vec<TypeSig>,
    /// Parameters after the vararg sentinel (call site signatures only). The
    /// sentinel is encoded only when this isn't empty.
    pub varargs: Vec<TypeSig>,
}

impl MethodSig {
    /// Whether this is an instance method, taking `this` as argument 0.
    pub fn has_this(&self) -> bool {
        self.flags.contains(SignatureFlags::HAS_THIS)
    }

    /// The number of values a call with this signature takes from the stack,
    /// not counting a `calli` function pointer: the parameters and varargs,
    /// plus the receiver of an instance method when `with_receiver` (it is not
    /// popped by `newobj`). With [`SignatureFlags::EXPLICIT_THIS`] the receiver
    /// is already listed as the first parameter, so it is counted only once.
    ///
    /// ```
    /// use hao::dotnet::signature::{MethodSig, SignatureFlags, TypeSig};
    ///
    /// let mut sig = MethodSig::new_static(TypeSig::VOID, vec![TypeSig::INT32]);
    /// assert_eq!(sig.stack_argument_count(true), 1);
    /// sig.flags |= SignatureFlags::HAS_THIS;
    /// assert_eq!(sig.stack_argument_count(true), 2); // call/callvirt
    /// assert_eq!(sig.stack_argument_count(false), 1); // newobj
    /// ```
    pub fn stack_argument_count(&self, with_receiver: bool) -> usize {
        let explicit_this = self.has_this() && self.flags.contains(SignatureFlags::EXPLICIT_THIS);
        let declared =
            (self.params.len() + self.varargs.len()).saturating_sub(explicit_this as usize);
        declared + (with_receiver && self.has_this()) as usize
    }

    /// A static managed method.
    pub fn new_static(ret: TypeSig, params: Vec<TypeSig>) -> Self {
        Self {
            ret,
            params,
            ..Default::default()
        }
    }

    /// The signature of a native function with the C calling convention, for `calli`.
    pub fn native(ret: TypeSig, params: Vec<TypeSig>) -> Self {
        Self {
            calling_convention: CallingConvention::C,
            ret,
            params,
            ..Default::default()
        }
    }

    /// A `calli` signature with `CallingConvention::Unmanaged` and
    /// `modopt(CallConvSuppressGCTransition)` + `modopt(CallConvCdecl)`
    /// wrapping the return type, keeping the calling thread in cooperative
    /// GC mode for the duration of the call — the GC cannot relocate
    /// managed objects while such calls (or sequences of them, see
    /// [`callchain!`](crate::callchain)) are in flight.
    ///
    /// The modifier nesting order (suppress outermost) is what the runtime
    /// expects; pass the two `System.Runtime.CompilerServices` modifier
    /// types resolved via `Module::corlib_type`.
    pub fn unmanaged_suppress_gc(
        ret: TypeSig,
        params: Vec<TypeSig>,
        callconv_cdecl: &TypeDefOrRef,
        callconv_suppress: &TypeDefOrRef,
    ) -> Self {
        let wrapped_ret = TypeSig::Modified {
            required: false,
            modifier: callconv_suppress.clone(),
            ty: Box::new(TypeSig::Modified {
                required: false,
                modifier: callconv_cdecl.clone(),
                ty: Box::new(ret),
            }),
        };
        Self {
            calling_convention: CallingConvention::Unmanaged,
            ret: wrapped_ret,
            params,
            ..Default::default()
        }
    }

    /// An instance managed method (or constructor, with a `void` return).
    pub fn new_instance(ret: TypeSig, params: Vec<TypeSig>) -> Self {
        Self {
            flags: SignatureFlags::HAS_THIS,
            ret,
            params,
            ..Default::default()
        }
    }
}

/// A field's signature: just its type. Bits of the header byte beyond the
/// field kind aren't kept.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct FieldSig {
    /// The field's type.
    pub ty: TypeSig,
}

impl FieldSig {
    /// A field of type `ty`, e.g. `FieldSig::new(TypeSig::INT32)`.
    pub fn new(ty: TypeSig) -> Self {
        Self { ty }
    }
}

/// A property's signature: its type and, for indexers, parameter types.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct PropertySig {
    /// Whether it is an instance property.
    pub has_this: bool,
    /// The property's type.
    pub ty: TypeSig,
    /// Indexer parameter types (`this[int i]`); empty for ordinary properties.
    pub params: Vec<TypeSig>,
}

impl PropertySig {
    /// Derives a property signature from its accessor methods.
    ///
    /// `has_this` comes from whichever accessor is present (a getter or setter).
    /// The property type is the getter's return type, or — with no getter — the
    /// setter's *last* parameter (the value it stores). The index parameters are
    /// the remaining parameters: all of the getter's, or the setter's but its
    /// last. At least one accessor should be given; with neither, the result is
    /// an empty `void` instance property.
    pub fn from_accessors(
        getter: Option<&crate::dotnet::entries::Method>,
        setter: Option<&crate::dotnet::entries::Method>,
    ) -> Self {
        let has_this = getter
            .map(|m| m.signature.has_this())
            .or_else(|| setter.map(|m| m.signature.has_this()))
            .unwrap_or(false);
        if let Some(getter) = getter {
            Self {
                has_this,
                ty: getter.signature.ret.clone(),
                params: getter.signature.params.clone(),
            }
        } else if let Some(setter) = setter {
            let mut params = setter.signature.params.clone();
            let ty = params.pop().unwrap_or(TypeSig::VOID);
            Self {
                has_this,
                ty,
                params,
            }
        } else {
            Self::default()
        }
    }
}

/// Signature of a [`MemberRef`](crate::dotnet::entries::MemberRef).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
#[cfg_attr(feature = "reflect", repr(C))]
pub enum MemberRefSig {
    /// A reference to a method.
    Method(MethodSig),
    /// A reference to a field.
    Field(FieldSig),
}

impl Default for MemberRefSig {
    fn default() -> Self {
        Self::Field(FieldSig::default())
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, collections::HashMap};

    use super::*;
    use crate::{
        dotnet::entries::{Entry, TypeRef},
        error::Result,
    };

    #[test]
    fn property_sig_from_accessors() {
        use crate::dotnet::entries::Method;
        use crate::prelude::MethodFlags;

        // Getter-only instance indexer: `int this[string] { get; }`.
        let getter = Method::new(
            MethodFlags::Public,
            "get_Item",
            MethodSig::new_instance(TypeSig::INT32, vec![TypeSig::STRING]),
        );
        let sig = PropertySig::from_accessors(Some(&getter), None);
        assert!(sig.has_this);
        assert_eq!(sig.ty, TypeSig::INT32);
        assert_eq!(sig.params, vec![TypeSig::STRING]);

        // Setter-only instance indexer: `int this[string] { set; }`. The value is
        // the setter's last parameter; the rest are index parameters.
        let setter = Method::new(
            MethodFlags::Public,
            "set_Item",
            MethodSig::new_instance(TypeSig::VOID, vec![TypeSig::STRING, TypeSig::INT32]),
        );
        let sig = PropertySig::from_accessors(None, Some(&setter));
        assert!(sig.has_this);
        assert_eq!(sig.ty, TypeSig::INT32);
        assert_eq!(sig.params, vec![TypeSig::STRING]);

        // A static setter-only ordinary property clears has_this and has no index.
        let static_setter = Method::new(
            MethodFlags::Public | MethodFlags::Static,
            "set_Value",
            MethodSig::new_static(TypeSig::VOID, vec![TypeSig::STRING]),
        );
        let sig = PropertySig::from_accessors(None, Some(&static_setter));
        assert!(!sig.has_this);
        assert_eq!(sig.ty, TypeSig::STRING);
        assert!(sig.params.is_empty());
    }

    #[test]
    fn modified_void_is_void() {
        let modifier = TypeDefOrRef::TypeRef(Entry::new(TypeRef {
            name: "IsExternalInit".into(),
            ..Default::default()
        }));
        let init_setter_ret = TypeSig::Modified {
            required: true,
            modifier: modifier.clone(),
            ty: Box::new(TypeSig::VOID),
        };
        assert!(init_setter_ret.is_void());
        let modified_int = TypeSig::Modified {
            required: false,
            modifier,
            ty: Box::new(TypeSig::INT32),
        };
        assert!(!modified_int.is_void());
    }

    #[test]
    fn unsigned_and_float_type_consts() {
        assert_eq!(TypeSig::U1, TypeSig::Primitive(PrimitiveType::U1));
        assert_eq!(TypeSig::BYTE, TypeSig::U1);
        assert_eq!(TypeSig::UINT32, TypeSig::Primitive(PrimitiveType::U4));
        assert_eq!(TypeSig::FLOAT32, TypeSig::Primitive(PrimitiveType::R4));
        assert_eq!(TypeSig::byte_array(), TypeSig::sz_array(TypeSig::U1));
        assert_eq!(
            TypeSig::byte_array(),
            TypeSig::SzArray(Box::new(TypeSig::Primitive(PrimitiveType::U1)))
        );
        assert_eq!(FieldSig::new(TypeSig::INT32).ty, TypeSig::INT32);
    }

    #[test]
    fn primitive_type_names() {
        // keyword() stays the C# keyword even though a BCL alias was added.
        assert_eq!(PrimitiveType::I4.keyword(), "int");
        assert_eq!(PrimitiveType::Object.keyword(), "object");
        assert_eq!(PrimitiveType::I.keyword(), "nint");
        // from_clr_name resolves the BCL simple name...
        assert_eq!(
            PrimitiveType::from_clr_name("Int32"),
            Some(PrimitiveType::I4)
        );
        assert_eq!(
            PrimitiveType::from_clr_name("IntPtr"),
            Some(PrimitiveType::I)
        );
        assert_eq!(
            PrimitiveType::from_clr_name("Object"),
            Some(PrimitiveType::Object)
        );
        assert_eq!(
            PrimitiveType::from_clr_name("TypedReference"),
            Some(PrimitiveType::TypedByRef)
        );
        // ...and the keyword also parses, but unknown names do not.
        assert_eq!(PrimitiveType::from_clr_name("int"), Some(PrimitiveType::I4));
        assert_eq!(PrimitiveType::from_clr_name("Nope"), None);
    }

    #[derive(Default)]
    struct Tokens(RefCell<HashMap<u32, Entry<TypeRef>>>);

    impl TokenResolver for Tokens {
        fn type_def_or_ref(&self, coded: u32) -> Result<TypeDefOrRef> {
            let entry = self
                .0
                .borrow_mut()
                .entry(coded)
                .or_insert_with(|| {
                    Entry::new(TypeRef {
                        name: format!("T{}", coded),
                        ..Default::default()
                    })
                })
                .clone();
            Ok(TypeDefOrRef::TypeRef(entry))
        }
    }

    impl TokenEncoder for Tokens {
        fn type_def_or_ref(&mut self, ty: &TypeDefOrRef) -> Result<u32> {
            let TypeDefOrRef::TypeRef(t) = ty else {
                unreachable!()
            };
            Ok(*self.0.borrow().iter().find(|(_, e)| e.ptr_eq(t)).unwrap().0)
        }
    }

    fn method(blob: &[u8]) -> MethodSig {
        SignatureReader::new(blob, &Tokens::default())
            .read_method_sig()
            .unwrap()
    }

    fn write_method(sig: &MethodSig, tokens: &mut Tokens) -> Vec<u8> {
        let mut w = SignatureWriter::new(tokens);
        w.write_method_sig(sig).unwrap();
        w.finish()
    }

    #[test]
    fn a_method_header_keeps_every_high_bit() {
        // HAS_THIS plus the bit no flag names.
        let blob = [0xA0, 0x00, 0x01];
        let sig = method(&blob);
        assert_eq!(sig.flags.bits(), 0xA0);
        assert_eq!(write_method(&sig, &mut Tokens::default()), blob);
    }

    #[test]
    fn encoding_normalizes_what_the_model_does_not_hold() {
        let mut tokens = Tokens::default();
        // A vararg sentinel with nothing after it is not written back.
        let sig = method(&[0x05, 0x01, 0x01, 0x08, 0x41]);
        assert!(sig.varargs.is_empty());
        assert_eq!(write_method(&sig, &mut tokens), [0x05, 0x01, 0x01, 0x08]);

        // The high bits of a field signature's header are not kept.
        let field = SignatureReader::new(&[0x26, 0x08], &tokens)
            .read_field_sig()
            .unwrap();
        let mut w = SignatureWriter::new(&mut tokens);
        w.write_field_sig(&field).unwrap();
        assert_eq!(w.finish(), [0x06, 0x08]);
    }

    #[test]
    fn instance_method() {
        let sig = method(&[0x20, 0x02, 0x08, 0x08, 0x0E]);
        assert!(sig.has_this());
        assert_eq!(sig.ret, TypeSig::Primitive(PrimitiveType::I4));
        assert_eq!(
            sig.params,
            [
                TypeSig::Primitive(PrimitiveType::I4),
                TypeSig::Primitive(PrimitiveType::String)
            ]
        );
    }

    #[test]
    fn signed_and_unsigned_bytes_are_not_swapped() {
        let tokens = Tokens::default();
        let field = SignatureReader::new(&[0x06, 0x04], &tokens)
            .read_field_sig()
            .unwrap();
        assert_eq!(field.ty, TypeSig::Primitive(PrimitiveType::I1));
        assert_eq!(PrimitiveType::I1.keyword(), "sbyte");
        let field = SignatureReader::new(&[0x06, 0x19], &tokens)
            .read_field_sig()
            .unwrap();
        assert_eq!(field.ty, TypeSig::Primitive(PrimitiveType::U));
    }

    #[test]
    fn clr_names_round_trip() {
        use PrimitiveType as P;
        for primitive in [
            P::Boolean,
            P::Char,
            P::I1,
            P::U1,
            P::I2,
            P::U2,
            P::I4,
            P::U4,
            P::I8,
            P::U8,
            P::R4,
            P::R8,
            P::String,
            P::TypedByRef,
            P::I,
            P::U,
            P::Object,
        ] {
            let name = primitive.clr_name().unwrap();
            assert_eq!(
                PrimitiveType::from_clr_name(name),
                Some(primitive),
                "{name}"
            );
        }
        assert_eq!(P::Void.clr_name(), None);
    }

    #[test]
    fn varargs_after_sentinel() {
        let sig = method(&[0x05, 0x03, 0x01, 0x08, 0x41, 0x0A, 0x0D]);
        assert_eq!(sig.calling_convention, CallingConvention::VarArg);
        assert_eq!(sig.params, [TypeSig::Primitive(PrimitiveType::I4)]);
        assert_eq!(
            sig.varargs,
            [
                TypeSig::Primitive(PrimitiveType::I8),
                TypeSig::Primitive(PrimitiveType::R8)
            ]
        );
    }

    #[test]
    fn array_shape_with_negative_bounds() {
        let blob = [0x06, 0x14, 0x08, 0x02, 0x02, 0x03, 0x04, 0x02, 0x00, 0x7B];
        let tokens = Tokens::default();
        let field = SignatureReader::new(&blob, &tokens)
            .read_field_sig()
            .unwrap();
        let TypeSig::Array { shape, .. } = field.ty else {
            panic!()
        };
        assert_eq!(
            *shape,
            ArrayShape {
                rank: 2,
                sizes: vec![3, 4],
                lo_bounds: vec![0, -3]
            }
        );
    }

    #[test]
    fn compressed_signed_integers() {
        let mut tokens = Tokens::default();
        for (value, encoded) in [
            (3, &[0x06][..]),
            (-3, &[0x7B]),
            (64, &[0x80, 0x80]),
            (-64, &[0x01]),
            (8192, &[0xC0, 0x00, 0x40, 0x00]),
            (-8192, &[0x80, 0x01]),
            (268435455, &[0xDF, 0xFF, 0xFF, 0xFE]),
            (-268435456, &[0xC0, 0x00, 0x00, 0x01]),
        ] {
            let mut w = SignatureWriter::new(&mut tokens);
            w.write_compressed_i32(value).unwrap();
            assert_eq!(w.finish(), encoded, "encoding {}", value);
            let decoded = SignatureReader::new(encoded, &Tokens::default())
                .read_compressed_i32()
                .unwrap();
            assert_eq!(decoded, value);
        }
    }

    #[test]
    fn generic_method_with_modifiers_round_trips() {
        // generic<1> instance void (class T5, valuetype T13<!!0>[], modreq(T9) int32&, int32[0...,-3...])
        let blob = [
            0x30, 0x01, 0x04, 0x01, 0x12, 0x05, 0x1D, 0x15, 0x11, 0x0D, 0x01, 0x1E, 0x00, 0x1F,
            0x09, 0x10, 0x08, 0x14, 0x08, 0x02, 0x00, 0x02, 0x00, 0x7B,
        ];
        let mut tokens = Tokens::default();
        let sig = SignatureReader::new(&blob, &tokens)
            .read_method_sig()
            .unwrap();
        assert_eq!(sig.generic_param_count, 1);
        assert_eq!(sig.params.len(), 4);
        assert!(matches!(
            &sig.params[2],
            TypeSig::Modified { required: true, .. }
        ));
        assert_eq!(write_method(&sig, &mut tokens), blob);
    }

    #[test]
    fn only_objects_are_references() {
        let named = || TypeDefOrRef::TypeRef(Entry::new(TypeRef::default()));
        let modified = |ty| TypeSig::Modified {
            required: true,
            modifier: named(),
            ty: Box::new(ty),
        };
        let matrix = |element| TypeSig::array(element, ArrayShape::default());
        for reference in [
            TypeSig::OBJECT,
            TypeSig::class(named()),
            matrix(TypeSig::INT32),
            TypeSig::generic_class(named(), vec![TypeSig::INT32]),
            modified(TypeSig::STRING),
            TypeSig::pinned(modified(TypeSig::class(named()))),
        ] {
            assert!(reference.is_reference(), "{reference:?}");
        }
        for value in [
            TypeSig::VOID,
            TypeSig::NATIVE_INT,
            TypeSig::TYPED_REFERENCE,
            TypeSig::value_type(named()),
            TypeSig::generic_value_type(named(), vec![TypeSig::STRING]),
            TypeSig::ptr(TypeSig::INT32),
            TypeSig::MVar(0),
            TypeSig::FnPtr(Box::new(MethodSig::new_static(TypeSig::OBJECT, vec![]))),
            modified(TypeSig::INT32),
        ] {
            assert!(!value.is_reference(), "{value:?}");
        }
    }

    #[test]
    fn by_ref_and_pinned_wrap_their_element() {
        assert_eq!(
            TypeSig::by_ref(TypeSig::INT32),
            TypeSig::ByRef(Box::new(TypeSig::INT32))
        );
        assert_eq!(
            TypeSig::pinned(TypeSig::OBJECT),
            TypeSig::Pinned(Box::new(TypeSig::OBJECT))
        );
    }
}
