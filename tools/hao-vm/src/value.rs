//! The value model shared by the [emulator](crate::emul) and the
//! [interpreter](crate::interp).
//!
//! A [`Value`] is tracked only when fully known; anything else is
//! [`Value::Unknown`]. Reference-like values (arrays, element pointers, streams)
//! share their storage so aliasing and in-place mutation behave as on the CLR.

use std::rc::Rc;

use hao::dotnet::entries::{Entry, Field, TypeDef, TypeDefOrRef};
use hao::dotnet::il::{Instruction, OpCode, Operand};
use hao::dotnet::signature::{PrimitiveType, TypeSig};

/// A shared, mutable single-dimension array. Shared (`Rc`) so that `dup`ing an
/// array reference aliases the same storage, as the CLR does.
pub type Array = std::rc::Rc<std::cell::RefCell<ArrayData>>;

/// A single-dimension array's elements and element type. Derefs to its
/// elements, so it reads like the `Vec<Value>` it wraps.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ArrayData {
    /// The element type, when known (`None` for an array built without one).
    /// It is what gives the array a byte layout for `Buffer` operations.
    pub elem: Option<TypeSig>,
    /// The elements.
    pub items: Vec<Value>,
}

impl ArrayData {
    /// An array of `items` whose elements are of type `elem`.
    pub fn new(elem: Option<TypeSig>, items: Vec<Value>) -> Self {
        Self { elem, items }
    }

    /// A `byte[]` holding `bytes`.
    pub fn bytes(bytes: &[u8]) -> Self {
        Self::new(
            Some(TypeSig::Primitive(PrimitiveType::U1)),
            bytes.iter().map(|&b| Value::I32(b as i32)).collect(),
        )
    }

    /// The size in bytes of one element, for a primitive element type.
    pub fn elem_size(&self) -> Option<usize> {
        use PrimitiveType as P;
        Some(match self.elem.as_ref()? {
            TypeSig::Primitive(p) => match p {
                P::Boolean | P::I1 | P::U1 => 1,
                P::Char | P::I2 | P::U2 => 2,
                P::I4 | P::U4 | P::R4 => 4,
                P::I8 | P::U8 | P::R8 | P::I | P::U => 8,
                _ => return None,
            },
            _ => return None,
        })
    }
}

impl From<Vec<Value>> for ArrayData {
    /// An array of unknown element type.
    fn from(items: Vec<Value>) -> Self {
        Self { elem: None, items }
    }
}

impl std::ops::Deref for ArrayData {
    type Target = Vec<Value>;

    fn deref(&self) -> &Vec<Value> {
        &self.items
    }
}

impl std::ops::DerefMut for ArrayData {
    fn deref_mut(&mut self) -> &mut Vec<Value> {
        &mut self.items
    }
}

impl Value {
    /// A fresh array of `items`, of element type `elem`.
    pub fn array(elem: Option<TypeSig>, items: Vec<Value>) -> Value {
        Value::Array(std::rc::Rc::new(std::cell::RefCell::new(ArrayData::new(
            elem, items,
        ))))
    }

    /// The bytes of a byte array whose elements are all known; `None` for any
    /// other value.
    pub fn as_bytes(&self) -> Option<Vec<u8>> {
        match self {
            Value::Array(a) => a.borrow().iter().map(|v| Some(v.as_i32()? as u8)).collect(),
            _ => None,
        }
    }

    /// A fresh `byte[]` holding `bytes`.
    pub fn byte_array(bytes: &[u8]) -> Value {
        Value::Array(std::rc::Rc::new(std::cell::RefCell::new(ArrayData::bytes(
            bytes,
        ))))
    }
}

/// The signature type of an element type named by a `newarr`/`ldelem` token,
/// when it can be stated: a primitive or `string`/`object` by its well-known
/// name, an in-module type, or a type spec's own signature.
pub(crate) fn elem_sig(ty: &TypeDefOrRef) -> Option<TypeSig> {
    use hao::prelude::well_known::{SystemType as S, WellKnown};
    use PrimitiveType as P;
    Some(match ty {
        TypeDefOrRef::TypeDef(td) => {
            if td.get().is_value_type() {
                TypeSig::ValueType(ty.clone())
            } else {
                TypeSig::Class(ty.clone())
            }
        }
        TypeDefOrRef::TypeRef(r) => {
            let WellKnown::System(st) = r.get().well_known()? else {
                return None;
            };
            TypeSig::Primitive(match st {
                S::Boolean => P::Boolean,
                S::Char => P::Char,
                S::SByte => P::I1,
                S::Byte => P::U1,
                S::Int16 => P::I2,
                S::UInt16 => P::U2,
                S::Int32 => P::I4,
                S::UInt32 => P::U4,
                S::Int64 => P::I8,
                S::UInt64 => P::U8,
                S::Single => P::R4,
                S::Double => P::R8,
                S::IntPtr => P::I,
                S::UIntPtr => P::U,
                S::String => P::String,
                S::Object => P::Object,
                _ => return None,
            })
        }
        TypeDefOrRef::TypeSpec(spec) => spec.get().signature.clone(),
    })
}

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
    StaticRef(crate::statics::StaticField),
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
    /// `default(T)` for `T` = `ty`, as the CLR zero-initializes a field or
    /// local of that type: `0`, `0.0`, `null`, or a fresh instance of an
    /// in-module struct. [`Value::Unknown`] for a type not modeled.
    ///
    /// ```
    /// use hao::dotnet::signature::TypeSig;
    /// use hao_vm::Value;
    ///
    /// assert_eq!(Value::default_of(&TypeSig::INT32), Value::I32(0));
    /// assert_eq!(Value::default_of(&TypeSig::STRING), Value::Null);
    /// ```
    pub fn default_of(ty: &TypeSig) -> Value {
        zero_default(ty)
    }

    /// This value as assigning it stores it: an instance of a struct is
    /// copied, so a later write to one copy isn't seen through the other;
    /// anything else (a scalar, or a reference) is itself.
    pub fn value_copy(self) -> Value {
        match self {
            Value::Object(o) if o.borrow().is_value_type() => {
                let copy = o.borrow().copy_value();
                Value::Object(Rc::new(std::cell::RefCell::new(copy)))
            }
            other => other,
        }
    }

    /// `value` boxed as `ty`.
    pub fn boxed(ty: BoxedType, value: Value) -> Value {
        Value::Boxed(Rc::new(Boxed { ty, value }))
    }

    /// The struct inside a box of an in-module value type.
    pub fn boxed_object(&self) -> Option<&Object> {
        match self {
            Value::Boxed(b) => match &b.value {
                Value::Object(o) => Some(o),
                _ => None,
            },
            _ => None,
        }
    }

    /// The value inside a box, or the value itself if it isn't one.
    pub fn unboxed(&self) -> &Value {
        match self {
            Value::Boxed(b) => &b.value,
            other => other,
        }
    }
}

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
pub struct Native(std::rc::Rc<std::cell::RefCell<dyn NativeObject>>);

impl Native {
    /// Wraps `value` as a shared native handle.
    pub fn new<T: NativeObject>(value: T) -> Self {
        Native(std::rc::Rc::new(std::cell::RefCell::new(value)))
    }

    /// Whether both handles are the same object.
    pub fn ptr_eq(&self, other: &Native) -> bool {
        std::rc::Rc::ptr_eq(&self.0, &other.0)
    }

    /// Runs `f` with a shared reference to the state as `T`, or returns `None`
    /// if this handle holds some other native type.
    pub fn with<T: NativeObject, R>(&self, f: impl FnOnce(&T) -> R) -> Option<R> {
        let borrow = self.0.borrow();
        let any: &dyn std::any::Any = &*borrow;
        any.downcast_ref::<T>().map(f)
    }

    /// Runs `f` with a mutable reference to the state as `T`, or returns `None`
    /// if this handle holds some other native type.
    pub fn with_mut<T: NativeObject, R>(&self, f: impl FnOnce(&mut T) -> R) -> Option<R> {
        let mut borrow = self.0.borrow_mut();
        let any: &mut dyn std::any::Any = &mut *borrow;
        any.downcast_mut::<T>().map(f)
    }

    /// Dispatches a `System.Object` virtual `method` to the held object's
    /// override, or `None` if it models none.
    pub fn object_virtual(&self, method: ObjectVirtual, args: &[Value]) -> Option<Value> {
        let borrow = self.0.borrow();
        borrow.as_object_virtual()?.dispatch(method, args)
    }

    /// Runs `f` over the held object viewed as a [`Collection`], or returns
    /// `None` if it isn't one.
    pub fn collection<R>(&self, f: impl FnOnce(&dyn Collection) -> R) -> Option<R> {
        let borrow = self.0.borrow();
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
        write!(f, "Native({})", self.0.borrow().type_name())
    }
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
    /// The BCL part of an instance whose type derives from a modeled BCL type
    /// (an in-module exception's `System.Exception` state), set by its base
    /// constructor.
    pub native_base: Option<Native>,
    /// The type arguments of a generic type's instance (`int` of a
    /// `Box<int>`), which its methods run under; empty otherwise.
    pub type_args: Vec<TypeSig>,
}

impl ObjectState {
    /// A freshly-allocated instance of `ty` with no fields set yet.
    pub fn new(ty: Entry<TypeDef>) -> Self {
        Self {
            ty,
            fields: Vec::new(),
            native_base: None,
            type_args: Vec::new(),
        }
    }

    /// Reads an instance field. A field never written reads as its CLR
    /// zero-initialized default (`0`/`0.0`/`null`), as the runtime guarantees for
    /// a freshly-allocated object — not `Unknown`, which would poison any
    /// arithmetic or branch that reads a field before it is first assigned.
    pub fn load(&self, field: &Entry<Field>) -> Value {
        self.fields
            .iter()
            .find(|(f, _)| f.ptr_eq(field))
            .map(|(_, v)| v.clone())
            .unwrap_or_else(|| {
                let ty = &field.get().signature.ty;
                zero_default(&ty.instantiate(&self.type_args, &[]))
            })
    }

    /// Writes an instance field, as the field's type holds the value: an
    /// `int32` stored to a `byte` field keeps its low byte, a `float` field
    /// rounds to `float32`.
    pub fn store(&mut self, field: &Entry<Field>, value: Value) {
        let value = {
            let declared = &field.get().signature.ty;
            if declared.is_open() {
                crate::storage::stored_as(value, &declared.instantiate(&self.type_args, &[]))
            } else {
                crate::storage::stored_as(value, declared)
            }
        };
        match self.fields.iter_mut().find(|(f, _)| f.ptr_eq(field)) {
            Some(slot) => slot.1 = value,
            None => self.fields.push((field.clone(), value)),
        }
    }

    /// The object stored in `field`, promoting an absent or zero-initialized slot
    /// to a fresh instance of `ty`. Models an in-place value-type struct field
    /// (`this.inner.x`): the struct lives in the field slot, shared so writes
    /// through the returned object are seen through the field.
    pub fn field_object(&mut self, field: &Entry<Field>, ty: Entry<TypeDef>) -> Object {
        if let Some((_, Value::Object(o))) = self.fields.iter().find(|(f, _)| f.ptr_eq(field)) {
            return o.clone();
        }
        let obj: Object = std::rc::Rc::new(std::cell::RefCell::new(ObjectState::new(ty)));
        self.store(field, Value::Object(obj.clone()));
        obj
    }

    /// A copy of this value-type instance, as assigning a struct makes one:
    /// its fields are copied, a nested struct field copied in turn, and a
    /// reference field still refers to the same object.
    pub fn copy_value(&self) -> ObjectState {
        ObjectState {
            ty: self.ty.clone(),
            fields: self
                .fields
                .iter()
                .map(|(field, value)| (field.clone(), value.clone().value_copy()))
                .collect(),
            native_base: self.native_base.clone(),
            type_args: self.type_args.clone(),
        }
    }

    /// Whether this is an instance of a value type (a struct), which is
    /// copied on assignment rather than shared.
    pub fn is_value_type(&self) -> bool {
        self.ty.get().is_value_type()
    }

    /// Wraps this state in a shared [`Value::Object`], ready to pass to the
    /// interpreter. Equivalent to `Value::from(state)`.
    pub fn into_object(self) -> Value {
        self.into()
    }
}

impl From<ObjectState> for Value {
    fn from(state: ObjectState) -> Self {
        Value::Object(std::rc::Rc::new(std::cell::RefCell::new(state)))
    }
}

/// Builds a [`Value::Object`] to hand to the interpreter as a method argument or
/// receiver (`this`). Set fields by their [`Entry<Field>`] or by name on the
/// object's type, then [`build`](ObjectBuilder::build).
///
/// ```no_run
/// # use hao_vm::{ObjectBuilder, Value};
/// # fn demo(ty: hao::dotnet::entries::Entry<hao::dotnet::entries::TypeDef>) -> Option<Value> {
/// let this = ObjectBuilder::new(ty)
///     .field_named("Health", Value::I32(100))?
///     .field_named("Name", Value::Str("hero".into()))?
///     .build();
/// # Some(this)
/// # }
/// ```
pub struct ObjectBuilder {
    state: ObjectState,
}

impl ObjectBuilder {
    /// A fresh object of type `ty`, with all fields at their defaults.
    pub fn new(ty: Entry<TypeDef>) -> Self {
        Self {
            state: ObjectState::new(ty),
        }
    }

    /// Sets a field by its entry.
    pub fn field(mut self, field: &Entry<Field>, value: Value) -> Self {
        self.state.store(field, value);
        self
    }

    /// Sets a field by name, resolved on the object's type. Returns `None` if the
    /// type has no field with that name.
    pub fn field_named(mut self, name: &str, value: Value) -> Option<Self> {
        let field = self
            .state
            .ty
            .get()
            .fields
            .iter()
            .find(|f| f.get().name == name)
            .cloned()?;
        self.state.store(&field, value);
        Some(self)
    }

    /// Finishes the object, ready to pass to the interpreter.
    pub fn build(self) -> Value {
        self.state.into()
    }
}

/// A modeled .NET `MemoryStream`: a shared backing byte buffer (so
/// writes are visible through the `byte[]` it was built over), a read/write
/// position, and whether it was opened writable.
#[derive(Debug, Clone, PartialEq)]
pub struct ByteStream {
    /// The backing buffer; each element holds one byte as `Value::I32` (0..=255).
    pub buf: Array,
    /// The current read/write position.
    pub pos: usize,
    /// Whether writes are permitted (`CanWrite`).
    pub writable: bool,
}

impl ByteStream {
    /// A stream over `buf`, positioned at the start.
    pub fn new(buf: Array, writable: bool) -> Self {
        Self {
            buf,
            pos: 0,
            writable,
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
    pub fn read_byte(&mut self) -> i32 {
        let byte = self.buf.borrow().get(self.pos).and_then(|v| v.as_i32());
        match byte {
            Some(b) => {
                self.pos += 1;
                b & 0xff
            }
            None => -1,
        }
    }

    /// Writes one byte at the current position — overwriting, or appending if at
    /// the buffer's end — and advances. Returns `None` if the stream isn't
    /// writable or the write would leave a gap past the end.
    pub fn write_byte(&mut self, byte: u8) -> Option<()> {
        if !self.writable {
            return None;
        }
        let mut buf = self.buf.borrow_mut();
        match self.pos.cmp(&buf.len()) {
            std::cmp::Ordering::Less => buf[self.pos] = Value::I32(byte as i32),
            std::cmp::Ordering::Equal => buf.push(Value::I32(byte as i32)),
            std::cmp::Ordering::Greater => return None,
        }
        drop(buf);
        self.pos += 1;
        Some(())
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

    /// The modeled native object ([`Native`]: a `StringBuilder`, stream, …), if
    /// this is one.
    pub fn into_native(self) -> Option<Native> {
        match self {
            Value::Native(n) => Some(n),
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
            _ => true,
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
            | Value::Encoding(_) => Some(true),
            // A struct, never null.
            Value::TypedRef(_) => None,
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

/// The zero-initialized element of a `newarr <ty>` array: integer zero of the
/// right width for a primitive, `0.0` for a float, `null` for a reference type.
/// A value-type element of an in-module struct starts as `I32(0)`, a placeholder
/// that the first `ldelema` access promotes to a struct object in place; an
/// external value type we can't model starts as [`Value::Unknown`].
pub(crate) fn element_default(ty: &TypeDefOrRef) -> Value {
    use hao::prelude::well_known::{SystemType as S, TypeName, WellKnown};
    match ty {
        // An in-module enum is its underlying integer (`long`-backed: `I64`).
        TypeDefOrRef::TypeDef(td) if td.get().is_enum() => crate::enums::underlying(ty)
            .map(|p| zero_default(&TypeSig::Primitive(p)))
            .unwrap_or(Value::Unknown),
        TypeDefOrRef::TypeDef(td) => {
            if td.get().is_value_type() {
                Value::I32(0)
            } else {
                Value::Null
            }
        }
        TypeDefOrRef::TypeRef(r) => match r.get().well_known() {
            Some(WellKnown::System(st)) => match st {
                S::Boolean
                | S::Char
                | S::SByte
                | S::Byte
                | S::Int16
                | S::UInt16
                | S::Int32
                | S::UInt32 => Value::I32(0),
                S::Int64 | S::UInt64 | S::IntPtr | S::UIntPtr => Value::I64(0),
                S::Single => Value::F64(0.0, FloatWidth::R4),
                S::Double => Value::F64(0.0, FloatWidth::R8),
                other if other.is_value_type() => {
                    crate::BclValue::zero_of(ty).map_or(Value::Unknown, Value::Bcl)
                }
                _ => Value::Null,
            },
            Some(wk) if !wk.is_value_type() => Value::Null,
            _ => Value::Unknown,
        },
        TypeDefOrRef::TypeSpec(spec) => match &spec.get().signature {
            TypeSig::Var(_) | TypeSig::MVar(_) => Value::Unknown,
            sig => zero_default(sig),
        },
    }
}

/// The zero value `initobj <ty>` stores: a fresh instance of an in-module
/// struct, otherwise the type's zero (see [`zero_default`]).
pub(crate) fn type_default(ty: &TypeDefOrRef) -> Value {
    zero_default(&TypeSig::of_type(ty))
}

/// The CLR zero-initialized default for a field of type `ty`: `0` for integers
/// (and `bool`/`char`), `0.0` for floating point, `null` for reference types,
/// and [`Value::Unknown`] for anything not modeled (structs, pointers, generics).
pub(crate) fn zero_default(ty: &TypeSig) -> Value {
    use PrimitiveType as P;
    match ty {
        TypeSig::Primitive(p) => match p {
            P::Boolean | P::Char | P::I1 | P::U1 | P::I2 | P::U2 | P::I4 | P::U4 => Value::I32(0),
            P::I8 | P::U8 | P::I | P::U => Value::I64(0),
            P::R4 => Value::F64(0.0, FloatWidth::R4),
            P::R8 => Value::F64(0.0, FloatWidth::R8),
            P::String | P::Object => Value::Null,
            _ => Value::Unknown,
        },
        TypeSig::Class(_) | TypeSig::SzArray(_) | TypeSig::Array { .. } => Value::Null,
        // An in-module value-type field zero-initializes to a fresh struct whose
        // own fields default lazily — modeled as an object, like a value-type
        // array element. (An external struct can't be modeled: `Unknown`.)
        // An in-module enum is its underlying integer.
        TypeSig::ValueType(ty @ TypeDefOrRef::TypeDef(td)) if td.get().is_enum() => {
            crate::enums::underlying(ty)
                .map(|p| zero_default(&TypeSig::Primitive(p)))
                .unwrap_or(Value::Unknown)
        }
        TypeSig::ValueType(TypeDefOrRef::TypeDef(td)) => ObjectState::new(td.clone()).into_object(),
        // An instance of an in-module generic struct, which keeps its
        // arguments for its fields' defaults and its methods.
        TypeSig::GenericInst { generic, args } => match &**generic {
            // An enum nested in a generic type is generic itself
            // (`Outer<T>.Flags`): still its underlying integer.
            TypeSig::ValueType(ty @ TypeDefOrRef::TypeDef(td)) if td.get().is_enum() => {
                crate::enums::underlying(ty)
                    .map(|p| zero_default(&TypeSig::Primitive(p)))
                    .unwrap_or(Value::Unknown)
            }
            TypeSig::ValueType(TypeDefOrRef::TypeDef(td)) => {
                let mut state = ObjectState::new(td.clone());
                state.type_args = args.clone();
                state.into_object()
            }
            TypeSig::Class(_) => Value::Null,
            TypeSig::ValueType(ty) if crate::intrinsics::wraps_task(ty) => Value::Null,
            _ => Value::Unknown,
        },
        // A builder, awaiter or awaitable wraps a task: `default` wraps none.
        TypeSig::ValueType(ty) if crate::intrinsics::wraps_task(ty) => Value::Null,
        // A primitive named by its type (`valuetype System.IntPtr`), or a BCL
        // struct held by value: `DateTime`, `TimeSpan`.
        TypeSig::ValueType(ty) => match elem_sig(ty) {
            Some(primitive @ TypeSig::Primitive(_)) => zero_default(&primitive),
            _ => crate::BclValue::zero_of(ty).map_or(Value::Unknown, Value::Bcl),
        },
        _ => Value::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodings_replace_what_they_cannot_represent() {
        assert_eq!(TextEncoding::Ascii.decode(&[b'a', 0xC3, 0xA9]), "a??");
        assert_eq!(TextEncoding::Ascii.encode("é😀"), b"???");
        assert_eq!(TextEncoding::Utf16Le.decode(&[b'a', 0, b'b']), "a\u{FFFD}");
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
