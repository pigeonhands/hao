//! The value model shared by the [emulator](crate::emul) and the
//! [interpreter](crate::interp).
//!
//! A [`Value`] is tracked only when fully known; anything else is
//! [`Value::Unknown`]. Reference-like values (arrays, element pointers, streams)
//! share their storage so aliasing and in-place mutation behave as on the CLR.

use hao::dotnet::entries::{Entry, Field, TypeDef};
use hao::dotnet::il::{Instruction, OpCode, Operand};

/// A shared, mutable single-dimension array of [`Value`]s. Shared (`Rc`) so that
/// `dup`ing an array reference aliases the same storage, as the CLR does.
pub type Array = std::rc::Rc<std::cell::RefCell<Vec<Value>>>;

/// An abstractly-interpreted value. Anything not fully known is [`Unknown`](Value::Unknown).
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    /// Not statically known.
    Unknown,
    /// A null reference.
    Null,
    /// A known 32-bit integer (also used for `bool`/`char` as `0`/`1`/code unit).
    I32(i32),
    /// A known 64-bit integer.
    I64(i64),
    /// A known floating-point value (`r4` or `r8`).
    F64(f64),
    /// A known string literal.
    Str(String),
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
    /// A `MemoryStream` over a known byte buffer, with a read position. Shared,
    /// so reads advance the position seen through every alias.
    Stream(std::rc::Rc<std::cell::RefCell<ByteStream>>),
    /// An instance of an in-module reference type, created by `newobj`. Shared
    /// (`Rc`) so passing it as `this` mutates the caller's instance, as the CLR
    /// does for reference types.
    Object(Object),
}

/// A heap object instance: its concrete type plus its instance-field slots.
pub type Object = std::rc::Rc<std::cell::RefCell<ObjectState>>;

/// The state of a modeled [`Object`](Value::Object): the concrete type it was
/// constructed as, and its instance fields (those written so far).
#[derive(Debug, Clone, PartialEq)]
pub struct ObjectState {
    /// The instance's concrete type — drives field identity and virtual dispatch.
    pub ty: Entry<TypeDef>,
    /// Instance-field slots, keyed by field identity (`ptr_eq`); a field never
    /// stored is [`Value::Unknown`] when read (its default is not modeled).
    pub fields: Vec<(Entry<Field>, Value)>,
}

impl ObjectState {
    /// A freshly-allocated instance of `ty` with no fields set yet.
    pub fn new(ty: Entry<TypeDef>) -> Self {
        Self {
            ty,
            fields: Vec::new(),
        }
    }

    /// Reads an instance field (`Unknown` if never written).
    pub fn load(&self, field: &Entry<Field>) -> Value {
        self.fields
            .iter()
            .find(|(f, _)| f.ptr_eq(field))
            .map(|(_, v)| v.clone())
            .unwrap_or(Value::Unknown)
    }

    /// Writes an instance field.
    pub fn store(&mut self, field: &Entry<Field>, value: Value) {
        match self.fields.iter_mut().find(|(f, _)| f.ptr_eq(field)) {
            Some(slot) => slot.1 = value,
            None => self.fields.push((field.clone(), value)),
        }
    }
}

/// The state of a modeled [`MemoryStream`](Value::Stream): its bytes and read
/// position.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ByteStream {
    /// The backing bytes.
    pub bytes: Vec<u8>,
    /// The current read position.
    pub pos: usize,
}

/// The text encodings the interpreter can decode (`Encoding.GetString`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextEncoding {
    /// UTF-8.
    Utf8,
    /// UTF-16 little-endian (`System.Text.Encoding.Unicode`).
    Utf16Le,
    /// ASCII.
    Ascii,
}

impl TextEncoding {
    /// Decodes `bytes` to a string (lossily), per the encoding.
    pub fn decode(self, bytes: &[u8]) -> String {
        match self {
            TextEncoding::Utf8 | TextEncoding::Ascii => String::from_utf8_lossy(bytes).into_owned(),
            TextEncoding::Utf16Le => {
                let (pairs, _) = bytes.as_chunks::<2>();
                let units: Vec<u16> = pairs.iter().map(|&c| u16::from_le_bytes(c)).collect();
                String::from_utf16_lossy(&units)
            }
        }
    }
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
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::Str(s) => Some(s),
            _ => None,
        }
    }

    /// Whether the value is known (not [`Unknown`](Value::Unknown)).
    pub fn is_known(&self) -> bool {
        !matches!(self, Value::Unknown)
    }

    /// Truthiness for a conditional branch, if statically known. A known
    /// reference (string, array, stream, object) is non-null, hence `true`.
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Value::I32(v) => Some(*v != 0),
            Value::I64(v) => Some(*v != 0),
            Value::Null => Some(false),
            Value::Str(_) | Value::Array(_) | Value::Stream(_) | Value::Object(_) => Some(true),
            _ => None,
        }
    }

    /// The single instruction that pushes this value, if one exists (a scalar,
    /// string or null — not an array, pointer, stream or unknown).
    pub fn load_instruction(&self) -> Option<Instruction> {
        Some(match self {
            Value::Str(s) => Instruction::ldstr(s.clone()),
            Value::I32(n) => Instruction::ldc_i4(*n),
            Value::I64(n) => Instruction::new(OpCode::Ldc_I8, Operand::Int64(*n)),
            Value::F64(n) => Instruction::new(OpCode::Ldc_R8, Operand::Float64(*n)),
            Value::Null => Instruction::simple(OpCode::Ldnull),
            Value::Array(_)
            | Value::Encoding(_)
            | Value::ElemRef(..)
            | Value::Stream(_)
            | Value::Object(_)
            | Value::Unknown => return None,
        })
    }
}
