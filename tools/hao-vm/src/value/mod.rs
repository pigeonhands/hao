//! The value model shared by the [emulator](crate::emul) and the
//! [interpreter](crate::interp).
//!
//! A [`Value`] is tracked only when fully known; anything else is
//! [`Value::Unknown`]. Reference-like values (arrays, element pointers, streams)
//! share their storage so aliasing and in-place mutation behave as on the CLR.

use std::rc::Rc;

use hao::dotnet::entries::{Entry, Field, TypeDefOrRef};
use hao::dotnet::il::{Instruction, OpCode, Operand};
use hao::dotnet::signature::{PrimitiveType, TypeSig};

pub use crate::vm_string::VmString;

mod array;
mod defaults;
mod identity;
mod native;
mod object;

pub(crate) use array::elem_sig;
pub use array::{Array, ArrayData};
pub(crate) use defaults::{element_default, type_default, zero_default};
pub use native::{
    ArrayEnumerator, ByteStream, Collection, Native, NativeObject, ObjectVirtual, StreamWriteError,
    TextEncoding, VirtualDispatch,
};
pub use object::{Object, ObjectBuilder, ObjectState};

/// The source width of a [`Value::F64`]: `float32` (`r4`) or `float64` (`r8`).
///
/// Floats are always computed as `f64` internally; this bit exists purely so a
/// value that entered as an `r4` (an `ldc.r4` literal, an `r4` field, a decoder
/// returning `float32`) re-emits as `ldc.r4` rather than silently widening to
/// `ldc.r8` — which would change the IL stack/constant type and `r4`-sensitive
/// rounding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FloatWidth {
    /// `float32` — emits `ldc.r4`.
    R4,
    /// `float64` — emits `ldc.r8`.
    R8,
}

impl FloatWidth {
    /// The result width of binary floating-point arithmetic: `r4` only when both
    /// operands are `r4`, matching ECMA-335 (anything involving `r8` widens).
    pub fn join(self, other: FloatWidth) -> FloatWidth {
        match (self, other) {
            (FloatWidth::R4, FloatWidth::R4) => FloatWidth::R4,
            _ => FloatWidth::R8,
        }
    }
}

/// An abstractly-interpreted value. Anything not fully known is [`Unknown`](Value::Unknown).
///
/// Equality is the CLR's for references: an array, object, pointer or box
/// reference equals another only when both refer to the same storage, never
/// by comparing contents, so comparing (or printing, which shows one level of
/// what a reference holds) terminates on cyclic object graphs.
#[derive(Clone)]
pub enum Value {
    /// Not statically known.
    Unknown,
    /// A null reference.
    Null,
    /// A known 32-bit integer (also used for `bool`/`char` as `0`/`1`/code unit).
    I32(i32),
    /// A known 64-bit integer.
    I64(i64),
    /// A known floating-point value, always held as `f64` for arithmetic but
    /// tagged with its source [`FloatWidth`] so an `r4` literal round-trips back
    /// to `ldc.r4` (not `ldc.r8`) when folded or inlined.
    F64(f64, FloatWidth),
    /// A known string literal.
    Str(VmString),
    /// A known single-dimension array (its length is known; elements may be
    /// individually `Unknown`).
    Array(Array),
    /// A `System.Text.Encoding` instance, by scheme — the receiver the
    /// interpreter needs to model `Encoding.GetString`.
    Encoding(TextEncoding),
    /// A managed pointer to an array element (`&array[index]`), as produced by
    /// `ldelema` and read/written through `ldind`/`stind`. Shares the array's
    /// storage, so writes are visible through the array.
    ElemRef(Array, usize),
    /// A modeled instance of a native (BCL) stateful type the interpreter can't
    /// run as IL — a `MemoryStream`, a `StringBuilder`, and so on — holding
    /// Rust-side state behind a [`NativeObject`]. Shared (`Rc`), so mutations
    /// through any alias, or through a fluent return value that is the same
    /// object, are visible everywhere, like the reference type it stands for.
    Native(Native),
    /// An instance of an in-module reference type, created by `newobj`. Shared
    /// (`Rc`) so passing it as `this` mutates the caller's instance, as the CLR
    /// does for reference types.
    Object(Object),
    /// A managed pointer to an object's field (`&obj.field`), as produced by
    /// `ldflda` — the field analogue of [`ElemRef`](Value::ElemRef). Used to
    /// access a value-type struct field in place (`this.inner.x`) or pass a field
    /// by reference; shares the object, so writes are visible through it.
    FieldRef(Object, Entry<Field>),
    /// A managed pointer to a local slot (`&local[index]`), as produced by
    /// `ldloca`. Lets `initobj` zero-initialize a value-type local to a struct
    /// object, and value-type method calls / field access reach that struct in
    /// place. Resolved against the current frame's locals when used.
    LocalRef(usize),
    /// A managed pointer to an argument slot (`&arg[index]`), as produced by
    /// `ldarga`: the argument analogue of [`LocalRef`](Value::LocalRef),
    /// resolved against the current frame's arguments.
    ArgRef(usize),
    /// A managed pointer to the value inside a box, as produced by `unbox`.
    /// Reads see the boxed value; a struct inside is reached in place, so a
    /// write to its fields changes the box, but a boxed scalar is read-only.
    BoxRef(Rc<Boxed>),
    /// An unmanaged pointer into a block of bytes: what `localloc` returns, or
    /// the address of a byte array's element converted to a `byte*`. Pointer
    /// arithmetic moves the offset; `ldind`/`stind` read and write bytes
    /// little-endian at their width.
    BytePtr(Array, usize),
    /// A `TypedReference` (`__makeref`): a managed pointer and the type it
    /// points to, as `mkrefany` makes one.
    TypedRef(Rc<TypedReference>),
    /// A managed pointer to a static field (`&Type.field`, of one
    /// instantiation of a generic type), as produced by `ldsflda`: read and
    /// written through the run's static store.
    StaticRef(Box<crate::statics::StaticField>),
    /// A value-type value boxed into an object by `box`: a non-null reference
    /// that remembers the type it was boxed as, for `unbox.any`, `isinst` and
    /// `ToString`. Equal to another box of the same type and value.
    Boxed(Rc<Boxed>),
    /// A value of a BCL struct held by value (`DateTime`, `TimeSpan`),
    /// copied on assignment like the struct it stands for.
    Bcl(crate::BclValue),
    /// A `System.Type`, from `typeof`, `GetType()` or a type handle. The
    /// runtime has one object per type, so equal types are the same
    /// reference.
    Type(crate::RuntimeType),
}

/// The contents of a [`Value::TypedRef`].
#[derive(Debug, Clone, PartialEq)]
pub struct TypedReference {
    /// The pointer.
    pub pointer: Value,
    /// The type of what it points to.
    pub ty: TypeSig,
}

/// The contents of a [`Value::Boxed`].
#[derive(Debug, Clone, PartialEq)]
pub struct Boxed {
    /// The type the value was boxed as.
    pub ty: BoxedType,
    /// The value, as it was on the stack.
    pub value: Value,
}

/// The type of a boxed value.
#[derive(Debug, Clone, PartialEq)]
pub enum BoxedType {
    /// A primitive: `int`, `bool`, `char`, `double`, ….
    Primitive(PrimitiveType),
    /// Any other value type: an enum, or a struct of another assembly.
    ValueType(TypeDefOrRef),
}

impl Value {
    /// The value as an `i32`, if known and integral.
    pub fn as_i32(&self) -> Option<i32> {
        match self {
            Value::I32(v) => Some(*v),
            Value::I64(v) => i32::try_from(*v).ok(),
            _ => None,
        }
    }

    /// The value as an `i64`, if known and integral.
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Value::I32(v) => Some(*v as i64),
            Value::I64(v) => Some(*v),
            _ => None,
        }
    }

    /// The value as a string, if it is a known literal.
    pub fn as_str(&self) -> Option<&VmString> {
        match self {
            Value::Str(s) => Some(s),
            _ => None,
        }
    }

    /// The modeled native object ([`Native`]: a `StringBuilder`, stream, …), if
    /// this is one.
    pub fn into_native(self) -> Option<Native> {
        match self {
            Value::Native(n) => Some(n),
            _ => None,
        }
    }

    /// The modeled BCL object this value is or carries: a native value itself,
    /// or the BCL part of an in-module object whose type derives from a
    /// modeled BCL type (a `class Bag : Dictionary<K, V>`'s dictionary).
    pub(crate) fn bcl_part(&self) -> Option<Native> {
        match self {
            Value::Native(native) => Some(native.clone()),
            Value::Object(object) => object.borrow().native_base.clone(),
            _ => None,
        }
    }

    /// Runs `f` on the native object as a `T`: `None` when this isn't a native
    /// value, or holds another type.
    pub fn with_native<T: NativeObject, R>(&self, f: impl FnOnce(&T) -> R) -> Option<R> {
        match self {
            Value::Native(n) => n.with(f),
            _ => None,
        }
    }

    /// Like [`with_native`](Self::with_native), with mutable access.
    pub fn with_native_mut<T: NativeObject, R>(&self, f: impl FnOnce(&mut T) -> R) -> Option<R> {
        match self {
            Value::Native(n) => n.with_mut(f),
            _ => None,
        }
    }

    /// Whether this is a known object reference: a string, array, encoding,
    /// native or in-module object, or a box. `null` and pointers aren't.
    pub(crate) fn is_reference(&self) -> bool {
        matches!(
            self,
            Value::Str(_)
                | Value::Array(_)
                | Value::Encoding(_)
                | Value::Native(_)
                | Value::Object(_)
                | Value::Boxed(_)
                | Value::Type(_)
        )
    }

    /// Whether `self` and `other` are the same object, as `ceq` compares two
    /// references: by identity, so two boxes of `1` are different objects.
    /// `None` where that isn't known, such as for two strings, which are the
    /// same object only if interned.
    pub fn same_reference(&self, other: &Value) -> Option<bool> {
        use std::rc::Rc;
        match (self, other) {
            (Value::Null, Value::Null) => Some(true),
            (Value::Null, r) | (r, Value::Null) => r.is_reference().then_some(false),
            (Value::Boxed(a), Value::Boxed(b)) => Some(Rc::ptr_eq(a, b)),
            (Value::Object(a), Value::Object(b)) => Some(Rc::ptr_eq(a, b)),
            (Value::Array(a), Value::Array(b)) => Some(Rc::ptr_eq(a, b)),
            (Value::Native(a), Value::Native(b)) => Some(a.ptr_eq(b)),
            (Value::Type(a), Value::Type(b)) => Some(a == b),
            (Value::Str(_), Value::Str(_)) | (Value::Encoding(_), Value::Encoding(_)) => None,
            // References of different kinds are different objects.
            (a, b) if a.is_reference() && b.is_reference() => Some(false),
            _ => None,
        }
    }

    /// Whether the value is known (not [`Unknown`](Value::Unknown)).
    pub fn is_known(&self) -> bool {
        match self {
            Value::Unknown => false,
            Value::Boxed(b) => b.value.is_known(),
            Value::Null
            | Value::I32(_)
            | Value::I64(_)
            | Value::F64(..)
            | Value::Str(_)
            | Value::Array(_)
            | Value::Encoding(_)
            | Value::ElemRef(..)
            | Value::Native(_)
            | Value::Object(_)
            | Value::FieldRef(..)
            | Value::LocalRef(_)
            | Value::ArgRef(_)
            | Value::BoxRef(_)
            | Value::BytePtr(..)
            | Value::TypedRef(_)
            | Value::StaticRef(_)
            | Value::Bcl(_)
            | Value::Type(_) => true,
        }
    }

    /// Truthiness for a conditional branch, if statically known. A known
    /// reference (string, array, stream, object) is non-null, hence `true`.
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Value::I32(v) => Some(*v != 0),
            Value::I64(v) => Some(*v != 0),
            Value::Null => Some(false),
            Value::Str(_)
            | Value::Array(_)
            | Value::Native(_)
            | Value::Object(_)
            | Value::Boxed(_)
            | Value::FieldRef(..)
            | Value::LocalRef(_)
            | Value::ArgRef(_)
            | Value::BoxRef(_)
            | Value::BytePtr(..)
            | Value::StaticRef(_)
            | Value::ElemRef(..)
            | Value::Type(_)
            | Value::Encoding(_) => Some(true),
            // Not known, or not something a branch tests: a float, and
            // structs held by value.
            Value::Unknown | Value::F64(..) | Value::TypedRef(_) | Value::Bcl(_) => None,
        }
    }

    /// The single instruction that pushes this value, if one exists (a scalar,
    /// string or null — not an array, pointer, stream or unknown).
    pub fn load_instruction(&self) -> Option<Instruction> {
        Some(match self {
            // A string with a lone surrogate isn't inlined: `ldstr` takes UTF-8 text.
            Value::Str(s) => Instruction::ldstr(s.to_string()?),
            Value::I32(n) => Instruction::ldc_i4(*n),
            Value::I64(n) => Instruction::new(OpCode::Ldc_I8, Operand::Int64(*n)),
            // Re-emit with the source width: an `r4` value becomes `ldc.r4` (its
            // `f64` narrowed back to `f32`), an `r8` value stays `ldc.r8`.
            Value::F64(n, FloatWidth::R4) => {
                Instruction::new(OpCode::Ldc_R4, Operand::Float32(*n as f32))
            }
            Value::F64(n, FloatWidth::R8) => Instruction::new(OpCode::Ldc_R8, Operand::Float64(*n)),
            Value::Null => Instruction::simple(OpCode::Ldnull),
            Value::Array(_)
            | Value::Encoding(_)
            | Value::ElemRef(..)
            | Value::Native(_)
            | Value::Object(_)
            | Value::FieldRef(..)
            | Value::LocalRef(_)
            | Value::ArgRef(_)
            | Value::BoxRef(_)
            | Value::BytePtr(..)
            | Value::TypedRef(_)
            | Value::StaticRef(_)
            | Value::Boxed(_)
            | Value::Bcl(_)
            | Value::Type(_)
            | Value::Unknown => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(target_pointer_width = "64")]
    fn a_value_is_24_bytes() {
        // Values are copied on every push, pop and local access, so a variant
        // larger than a fat pointer and a tag belongs in a box.
        assert_eq!(std::mem::size_of::<Value>(), 24);
    }

    #[test]
    fn encodings_replace_what_they_cannot_represent() {
        assert_eq!(TextEncoding::Ascii.decode(&[b'a', 0xC3, 0xA9]), "a??");
        assert_eq!(TextEncoding::Ascii.encode("é😀"), b"???");
        assert_eq!(TextEncoding::Utf16Le.decode(&[b'a', 0, b'b']), "a\u{FFFD}");
    }

    #[test]
    fn a_type_object_is_a_non_null_reference() {
        use hao::dotnet::signature::TypeSig;
        let ty = crate::RuntimeType::of(TypeSig::INT32).map(Value::Type);
        assert_eq!(ty.and_then(|ty| ty.as_bool()), Some(true));
        assert_eq!(Value::Unknown.as_bool(), None);
    }

    #[test]
    fn with_native_downcasts_or_gives_none() {
        let Value::Array(buf) = Value::array(None, vec![Value::I32(1); 3]) else {
            unreachable!()
        };
        let stream = Value::Native(Native::new(ByteStream::new(buf, false)));
        assert_eq!(stream.with_native(|s: &ByteStream| s.len()), Some(3));
        // Another native type, and a value that isn't native.
        assert_eq!(stream.with_native(|_: &ArrayEnumerator| ()), None);
        assert_eq!(Value::I32(1).with_native(|s: &ByteStream| s.len()), None);
        assert!(stream.into_native().is_some());
    }
}
