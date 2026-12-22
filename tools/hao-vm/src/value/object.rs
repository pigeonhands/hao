//! Heap object instances: [`Object`], [`ObjectState`] and [`ObjectBuilder`].

use hao::dotnet::entries::{Entry, Field, TypeDef};
use hao::dotnet::signature::TypeSig;

use super::defaults::zero_default;
use super::native::Native;
use super::Value;

/// A heap object instance: its concrete type plus its instance-field slots.
pub type Object = std::rc::Rc<std::cell::RefCell<ObjectState>>;

/// The state of a modeled [`Object`](Value::Object): the concrete type it was
/// constructed as, and its instance fields (those written so far).
#[derive(Debug)]
pub struct ObjectState {
    /// The instance's concrete type — drives field identity and virtual dispatch.
    pub ty: Entry<TypeDef>,
    /// Instance-field slots, keyed by field identity (`ptr_eq`); a field never
    /// stored reads as its zero-initialized default (see [`load`](Self::load)).
    pub fields: Vec<(Entry<Field>, Value)>,
    /// The BCL part of an instance whose type derives from a modeled BCL type
    /// (an in-module exception's `System.Exception` state), set by its base
    /// constructor.
    pub native_base: Option<Native>,
    /// The type arguments of a generic type's instance (`int` of a
    /// `Box<int>`), which its methods run under; empty otherwise.
    pub type_args: Vec<TypeSig>,
    born: u64,
    /// Whether `ty` was a value type when the instance was made.
    value_type: bool,
}

impl Clone for ObjectState {
    /// A new instance holding the same fields.
    fn clone(&self) -> Self {
        Self {
            ty: self.ty.clone(),
            fields: self.fields.clone(),
            native_base: self.native_base.clone(),
            type_args: self.type_args.clone(),
            born: crate::provenance::now(),
            value_type: self.value_type,
        }
    }
}

impl PartialEq for ObjectState {
    fn eq(&self, other: &Self) -> bool {
        self.ty == other.ty
            && self.fields == other.fields
            && self.native_base == other.native_base
            && self.type_args == other.type_args
    }
}

impl crate::provenance::Stamped for ObjectState {
    fn born(&self) -> u64 {
        self.born
    }
}

impl ObjectState {
    /// A freshly-allocated instance of `ty` with no fields set yet.
    pub fn new(ty: Entry<TypeDef>) -> Self {
        let value_type = ty.get().is_value_type();
        Self {
            ty,
            fields: Vec::new(),
            native_base: None,
            type_args: Vec::new(),
            born: crate::provenance::now(),
            value_type,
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
            born: crate::provenance::now(),
            value_type: self.value_type,
        }
    }

    /// Whether this is an instance of a value type (a struct), which is
    /// copied on assignment rather than shared: decided by the type the
    /// instance was [made](Self::new) as.
    pub fn is_value_type(&self) -> bool {
        self.value_type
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
