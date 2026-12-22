//! Modeled native (BCL) objects: the [`NativeObject`] extension point, [`Native`] handles, streams, enumerators and text encodings.

use super::array::Array;
use super::Value;

/// Rust-side state for a modeled native (BCL) object — the extension point for
/// stateful foreign types the interpreter can't run as IL ([`ByteStream`] for
/// `MemoryStream`, `StringBuilder` for the builder, …). Implement it on the
/// state struct and the type can live in a [`Value::Native`] without any change
/// to [`Value`] itself; intrinsics recover the concrete state by downcasting
/// (see [`Native::with`]/[`Native::with_mut`]).
///
/// The `Any` supertrait lets [`Native::with`]/[`Native::with_mut`] upcast a
/// `&dyn NativeObject` to `&dyn Any` and downcast to the concrete state, so an
/// impl only has to name itself — no `as_any` boilerplate.
pub trait NativeObject: std::any::Any + std::fmt::Debug {
    /// A short, stable name for the modeled type (`"StringBuilder"`), for
    /// diagnostics.
    fn type_name(&self) -> &'static str;

    /// This object's `System.Object` virtual overrides (`ToString`, …), if any.
    /// The default is `None`. (A `dyn Any` can't be downcast to an unrelated
    /// `dyn Trait` on stable Rust, so a native type opts in by returning
    /// `Some(self)` — one small bridge per method *group*.)
    fn as_object_virtual(&self) -> Option<&dyn VirtualDispatch<ObjectVirtual>> {
        None
    }

    /// This object viewed as an enumerable collection, if it is one: what lets
    /// `foreach`, `AddRange` and the collection constructors read any modeled
    /// collection. The default is `None`.
    fn as_collection(&self) -> Option<&dyn Collection> {
        None
    }
}

/// A modeled collection's contents, in enumeration order, plus a version that
/// changes on every mutation, so an enumerator can detect that its source was
/// modified while it was being walked.
pub trait Collection {
    /// The elements, in the order `foreach` visits them.
    fn items(&self) -> Vec<Value>;
    /// Bumped by every mutation.
    fn version(&self) -> u64;
}

/// A native object's overrides of one *group* of virtual BCL methods, dispatched
/// as a `callvirt` resolves against the receiver's real type at runtime. Generic
/// over the group enum `G` so the vocabulary grows by group (and by separate
/// `impl`s) rather than one giant enum — const generics can't take an enum on
/// stable, and a type-erased `dyn NativeObject` can't be downcast to a generic
/// trait object, so each group is bridged by its own `as_*` on [`NativeObject`].
pub trait VirtualDispatch<G> {
    /// Evaluate `method` (with `args`) on this object, or `None` if it does not
    /// model that one.
    fn dispatch(&self, method: G, args: &[Value]) -> Option<Value>;
}

/// The `System.Object` virtual methods (every reference type has them).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObjectVirtual {
    /// `Object.ToString()` — no arguments.
    ToString,
}

/// A shared handle to a [`NativeObject`] (see [`Value::Native`]). Cloning shares
/// the same instance; equality is reference identity (`Rc` pointer), matching
/// how the CLR compares reference types — two separately-built objects are never
/// equal even with identical contents.
#[derive(Clone)]
pub struct Native(std::rc::Rc<NativeCell<dyn NativeObject>>);

/// A native object's state, and when it was allocated.
struct NativeCell<T: ?Sized> {
    born: u64,
    state: std::cell::RefCell<T>,
}

impl Native {
    /// Wraps `value` as a shared native handle.
    pub fn new<T: NativeObject>(value: T) -> Self {
        Native(std::rc::Rc::new(NativeCell {
            born: crate::provenance::now(),
            state: std::cell::RefCell::new(value),
        }))
    }

    /// Whether both handles are the same object.
    pub fn ptr_eq(&self, other: &Native) -> bool {
        std::rc::Rc::ptr_eq(&self.0, &other.0)
    }

    /// Runs `f` with a shared reference to the state as `T`, or returns `None`
    /// if this handle holds some other native type.
    pub fn with<T: NativeObject, R>(&self, f: impl FnOnce(&T) -> R) -> Option<R> {
        let borrow = self.0.state.borrow();
        let any: &dyn std::any::Any = &*borrow;
        any.downcast_ref::<T>().map(f)
    }

    /// Runs `f` with a mutable reference to the state as `T`, or returns `None`
    /// if this handle holds some other native type. Also `None`, without
    /// running `f`, inside a [`Purity::ArgumentsOnly`](crate::Purity::ArgumentsOnly)
    /// run for an object that run didn't create.
    pub fn with_mut<T: NativeObject, R>(&self, f: impl FnOnce(&mut T) -> R) -> Option<R> {
        if !crate::provenance::may_write_heap(self.0.born) {
            return None;
        }
        let mut borrow = self.0.state.borrow_mut();
        let any: &mut dyn std::any::Any = &mut *borrow;
        any.downcast_mut::<T>().map(f)
    }

    /// Dispatches a `System.Object` virtual `method` to the held object's
    /// override, or `None` if it models none.
    pub fn object_virtual(&self, method: ObjectVirtual, args: &[Value]) -> Option<Value> {
        let borrow = self.0.state.borrow();
        borrow.as_object_virtual()?.dispatch(method, args)
    }

    /// Runs `f` over the held object viewed as a [`Collection`], or returns
    /// `None` if it isn't one.
    pub fn collection<R>(&self, f: impl FnOnce(&dyn Collection) -> R) -> Option<R> {
        let borrow = self.0.state.borrow();
        borrow.as_collection().map(f)
    }
}

impl PartialEq for Native {
    fn eq(&self, other: &Self) -> bool {
        std::rc::Rc::ptr_eq(&self.0, &other.0)
    }
}

impl std::fmt::Debug for Native {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Native({})", self.0.state.borrow().type_name())
    }
}

/// A modeled .NET `MemoryStream`: a shared backing byte buffer (so
/// writes are visible through the `byte[]` it was built over), a read/write
/// position, whether it was opened writable, and whether it may grow.
#[derive(Debug, Clone, PartialEq)]
pub struct ByteStream {
    /// The backing buffer; each element holds one byte as `Value::I32` (0..=255).
    pub buf: Array,
    /// The current read/write position.
    pub pos: usize,
    /// Whether writes are permitted (`CanWrite`).
    pub writable: bool,
    /// Whether a write at the end appends: so for a stream that owns its
    /// buffer (`new MemoryStream()`), not for one over a caller's `byte[]`,
    /// whose length is fixed.
    pub expandable: bool,
}

/// Why [`ByteStream::write_byte`] wrote nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum StreamWriteError {
    /// The stream isn't writable, or the write would grow a stream over a
    /// fixed array: .NET throws `NotSupportedException`.
    NotSupported,
    /// The write can't be modeled: it would leave a gap past the end, or
    /// the run in progress may not write the buffer.
    Unevaluable,
}

impl ByteStream {
    /// A stream over `buf`, positioned at the start. It can't grow past
    /// `buf`'s length.
    pub fn new(buf: Array, writable: bool) -> Self {
        Self {
            buf,
            pos: 0,
            writable,
            expandable: false,
        }
    }

    /// An empty, writable stream that grows as it is written.
    pub fn growable() -> Self {
        Self {
            buf: std::rc::Rc::new(std::cell::RefCell::new(super::ArrayData::bytes(&[]))),
            pos: 0,
            writable: true,
            expandable: true,
        }
    }

    /// The backing buffer's length in bytes.
    pub fn len(&self) -> usize {
        self.buf.borrow().len()
    }

    /// Whether the backing buffer is empty.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Reads the next byte and advances; `-1` at end, as `Stream.ReadByte`.
    /// `None`, without advancing, when the next byte isn't known.
    pub fn read_byte(&mut self) -> Option<i32> {
        let byte = match self.buf.borrow().get(self.pos) {
            Some(byte) => byte.as_i32()?,
            None => return Some(-1),
        };
        self.pos += 1;
        Some(byte & 0xff)
    }

    /// How many bytes a write of `count` bytes at the current position would
    /// add to the buffer.
    pub fn growth(&self, count: usize) -> usize {
        self.pos.saturating_add(count).saturating_sub(self.len())
    }

    /// Writes one byte at the current position — overwriting, or appending if at
    /// the end of a stream that may grow — and advances.
    pub fn write_byte(&mut self, byte: u8) -> Result<(), StreamWriteError> {
        if !self.writable {
            return Err(StreamWriteError::NotSupported);
        }
        let len = self.len();
        if self.pos > len {
            return Err(StreamWriteError::Unevaluable);
        }
        if self.pos == len && !self.expandable {
            return Err(StreamWriteError::NotSupported);
        }
        let mut buf = crate::provenance::write(&self.buf).ok_or(StreamWriteError::Unevaluable)?;
        if self.pos < len {
            buf[self.pos] = Value::I32(byte as i32);
        } else {
            buf.push(Value::I32(byte as i32));
        }
        drop(buf);
        self.pos += 1;
        Ok(())
    }
}

impl NativeObject for ByteStream {
    fn type_name(&self) -> &'static str {
        "MemoryStream"
    }
}

/// A modeled `IEnumerator<T>` over a known array — the enumerator a collection's
/// `GetEnumerator()` returns. `pos` is `None` before the first `MoveNext`, then
/// the current index.
#[derive(Debug, Clone, PartialEq)]
pub struct ArrayEnumerator {
    items: Array,
    pos: Option<usize>,
}

impl ArrayEnumerator {
    /// A fresh enumerator positioned before the first element.
    pub fn new(items: Array) -> Self {
        Self { items, pos: None }
    }

    /// Advances to the next element, returning whether one exists (`MoveNext`).
    pub fn move_next(&mut self) -> bool {
        let next = self.pos.map_or(0, |p| p + 1);
        self.pos = Some(next);
        next < self.items.borrow().len()
    }

    /// The element at the current position (`get_Current`), or `None` if the
    /// enumerator is before the first / past the last element.
    pub fn current(&self) -> Option<Value> {
        self.items.borrow().get(self.pos?).cloned()
    }
}

impl NativeObject for ArrayEnumerator {
    fn type_name(&self) -> &'static str {
        "IEnumerator"
    }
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
    /// Decodes `bytes` to a string (lossily), per the encoding, replacing
    /// what it can't decode as the encoding's replacement fallback does:
    /// ASCII turns each byte above 0x7F into `?`; UTF-8 and UTF-16 use
    /// U+FFFD, including for a trailing odd byte of UTF-16.
    pub fn decode(self, bytes: &[u8]) -> String {
        match self {
            TextEncoding::Utf8 => String::from_utf8_lossy(bytes).into_owned(),
            TextEncoding::Ascii => bytes
                .iter()
                .map(|&b| if b.is_ascii() { b as char } else { '?' })
                .collect(),
            TextEncoding::Utf16Le => {
                let (pairs, odd) = bytes.as_chunks::<2>();
                let units: Vec<u16> = pairs.iter().map(|&c| u16::from_le_bytes(c)).collect();
                let mut text = String::from_utf16_lossy(&units);
                if !odd.is_empty() {
                    text.push(char::REPLACEMENT_CHARACTER);
                }
                text
            }
        }
    }

    /// Encodes `s` to bytes, per the encoding. ASCII maps each non-ASCII
    /// UTF-16 code unit to `?` (so a character outside the BMP becomes `??`),
    /// as `Encoding.ASCII` does.
    pub fn encode(self, s: &str) -> Vec<u8> {
        match self {
            TextEncoding::Utf8 => s.as_bytes().to_vec(),
            TextEncoding::Ascii => s
                .encode_utf16()
                .map(|unit| u8::try_from(unit).ok().filter(u8::is_ascii).unwrap_or(b'?'))
                .collect(),
            TextEncoding::Utf16Le => s.encode_utf16().flat_map(u16::to_le_bytes).collect(),
        }
    }
}
