//! Static fields: the store a run reads and writes them in, shared across runs.

use hao::dotnet::entries::{Entry, Field, TypeDef};

use crate::value::Value;

/// A shared static-field store: each static's value, matched by the field's
/// identity, and the types whose static constructor has run. Threaded across
/// runs so one method's `stsfld` is visible to another's `ldsfld` (a decoder
/// populating a buffer that a decrypter later reads).
///
/// Statics are keyed by their FieldDef, so the instantiations of a generic
/// type (`Guard<int>.K`, `Guard<string>.K`) share one value.
#[derive(Debug, Clone, Default)]
pub struct StaticStore {
    fields: Vec<(Entry<Field>, Value)>,
    initialized: Vec<Entry<TypeDef>>,
}

impl StaticStore {
    /// An empty store: every static unknown, no type initialized.
    pub fn new() -> Self {
        Self::default()
    }

    /// The value of static `field` (`Unknown` if never written).
    pub fn get(&self, field: &Entry<Field>) -> Value {
        self.fields
            .iter()
            .find(|(f, _)| f.ptr_eq(field))
            .map(|(_, v)| v.clone())
            .unwrap_or(Value::Unknown)
    }

    /// Sets static `field` to `value`.
    pub fn set(&mut self, field: &Entry<Field>, value: Value) {
        match self.fields.iter_mut().find(|(f, _)| f.ptr_eq(field)) {
            Some(slot) => slot.1 = value,
            None => self.fields.push((field.clone(), value)),
        }
    }

    /// Every static written so far, with its value.
    pub fn iter(&self) -> impl Iterator<Item = (&Entry<Field>, &Value)> {
        self.fields.iter().map(|(f, v)| (f, v))
    }

    /// Whether type `ty`'s initialization has started in this store (its
    /// static constructor has run, or is running).
    pub fn is_initialized(&self, ty: &Entry<TypeDef>) -> bool {
        self.initialized.iter().any(|t| t.ptr_eq(ty))
    }

    /// Records type `ty` as initialized, so its static constructor doesn't
    /// run again against this store.
    pub fn mark_initialized(&mut self, ty: &Entry<TypeDef>) {
        if !self.is_initialized(ty) {
            self.initialized.push(ty.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hao::prelude::*;

    #[test]
    fn statics_and_initialized_types() {
        let mut module = Module::new("St", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let holder = module.add_static_class("St", "Holder").unwrap();
        let field = holder.add_field(Field::new(
            FieldFlags::Public | FieldFlags::Static,
            "S",
            FieldSig { ty: TypeSig::INT32 },
        ));
        let mut statics = StaticStore::new();
        assert_eq!(statics.get(&field), Value::Unknown);
        statics.set(&field, Value::I32(1));
        statics.set(&field, Value::I32(2));
        assert_eq!(statics.get(&field), Value::I32(2));
        assert_eq!(statics.iter().count(), 1);

        assert!(!statics.is_initialized(&holder));
        statics.mark_initialized(&holder);
        statics.mark_initialized(&holder);
        assert!(statics.is_initialized(&holder));
        assert_eq!(statics.initialized.len(), 1);
    }
}
