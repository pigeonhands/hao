//! Heap object instances: [`Object`], [`ObjectState`] and [`ObjectBuilder`].

use std::collections::HashMap;

use hao::dotnet::entries::{Entry, Field, TypeDef};
use hao::dotnet::signature::TypeSig;

use super::defaults::zero_default;
use super::native::Native;
use super::Value;

/// A heap object instance: its concrete type plus its instance-field slots.
pub type Object = std::rc::Rc<std::cell::RefCell<ObjectState>>;

/// The most fields an object finds one of by scanning them; past it, by a
/// map from the field to its slot.
const SCANNED_FIELDS: usize = 8;

/// The state of a modeled [`Object`](Value::Object): the concrete type it was
/// constructed as, and its instance fields (those written so far).
#[derive(Debug)]
pub struct ObjectState {
    /// The instance's concrete type — drives field identity and virtual dispatch.
    pub ty: Entry<TypeDef>,
    /// Instance-field slots, in the order the fields were first written; a
    /// field never stored reads as its zero-initialized default (see
    /// [`load`](Self::load)).
    fields: Vec<(Entry<Field>, Value)>,
    /// Where each field's slot is in `fields`, kept once there are more
    /// than [`SCANNED_FIELDS`] of them.
    slots: HashMap<Entry<Field>, usize>,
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
            slots: self.slots.clone(),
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
            slots: HashMap::new(),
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
        match self.slot(field) {
            Some(slot) => self.fields[slot].1.clone(),
            None => {
                let ty = &field.get().signature.ty;
                if ty.is_open() {
                    zero_default(&ty.instantiate(&self.type_args, &[]))
                } else {
                    zero_default(ty)
                }
            }
        }
    }

    /// The fields written so far with their values, in the order they were
    /// first written.
    pub fn fields(&self) -> &[(Entry<Field>, Value)] {
        &self.fields
    }

    /// Where `field`'s slot is, once the field has been written.
    fn slot(&self, field: &Entry<Field>) -> Option<usize> {
        if self.fields.len() <= SCANNED_FIELDS {
            self.fields.iter().position(|(f, _)| f.ptr_eq(field))
        } else {
            self.slots.get(field).copied()
        }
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
        match self.slot(field) {
            Some(slot) => self.fields[slot].1 = value,
            None => {
                self.fields.push((field.clone(), value));
                let count = self.fields.len();
                if count == SCANNED_FIELDS + 1 {
                    let slots = self.fields.iter().enumerate();
                    self.slots = slots.map(|(slot, (f, _))| (f.clone(), slot)).collect();
                } else if count > SCANNED_FIELDS {
                    self.slots.insert(field.clone(), count - 1);
                }
            }
        }
    }

    /// The object stored in `field`, promoting an absent or zero-initialized slot
    /// to a fresh instance of `ty`. Models an in-place value-type struct field
    /// (`this.inner.x`): the struct lives in the field slot, shared so writes
    /// through the returned object are seen through the field.
    pub fn field_object(&mut self, field: &Entry<Field>, ty: Entry<TypeDef>) -> Object {
        if let Some(Value::Object(o)) = self.slot(field).map(|slot| &self.fields[slot].1) {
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
            slots: self.slots.clone(),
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
/// use hao_vm::{ObjectBuilder, Value};
/// fn demo(ty: hao::dotnet::entries::Entry<hao::dotnet::entries::TypeDef>) -> Option<Value> {
///     let this = ObjectBuilder::new(ty)
///         .field_named("Health", Value::I32(100))?
///         .field_named("Name", Value::Str("hero".into()))?
///         .build();
///     Some(this)
/// }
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

#[cfg(test)]
mod tests {
    use hao::prelude::*;

    use super::*;

    #[test]
    fn an_object_of_many_fields_keeps_each_ones_value() {
        let mut module = Module::new("Wide", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let ty = module.add_static_class("Wide", "Record").unwrap();
        let fields: Vec<_> = (0..3 * SCANNED_FIELDS)
            .map(|n| {
                ty.add_field(Field::new(
                    FieldFlags::Public,
                    format!("F{n}"),
                    FieldSig { ty: TypeSig::INT32 },
                ))
            })
            .collect();
        let mut object = ObjectState::new(ty);
        for (n, field) in fields.iter().enumerate() {
            // Unwritten fields read as zero, however many are written.
            assert_eq!(object.load(field), Value::I32(0));
            object.store(field, Value::I32(n as i32 + 1));
        }
        for (n, field) in fields.iter().enumerate().rev() {
            assert_eq!(object.load(field), Value::I32(n as i32 + 1));
            object.store(field, Value::I32(-(n as i32)));
        }
        assert_eq!(object.fields().len(), fields.len());
        let copy = object.copy_value();
        for (n, field) in fields.iter().enumerate() {
            assert_eq!(copy.load(field), Value::I32(-(n as i32)));
        }
        assert_eq!(copy, object);
    }
}
