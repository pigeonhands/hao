//! Static fields: the store a run reads and writes them in, shared across runs.

use crate::value::Value;

/// A shared static-field store: `(field, value)` pairs, matched by identity.
/// Threaded across runs so one method's `stsfld` is visible to another's
/// `ldsfld` (a decoder populating a buffer that a decrypter later reads).
pub type StaticStore = Vec<(
    hao::dotnet::entries::Entry<hao::dotnet::entries::Field>,
    Value,
)>;

/// Reads a static's value from the store (`Unknown` if never written).
pub(crate) fn static_get(
    statics: &StaticStore,
    field: &hao::dotnet::entries::Entry<hao::dotnet::entries::Field>,
) -> Value {
    statics
        .iter()
        .find(|(f, _)| f.ptr_eq(field))
        .map(|(_, v)| v.clone())
        .unwrap_or(Value::Unknown)
}

/// Writes a static's value into the store.
pub(crate) fn static_set(
    statics: &mut StaticStore,
    field: &hao::dotnet::entries::Entry<hao::dotnet::entries::Field>,
    value: Value,
) {
    match statics.iter_mut().find(|(f, _)| f.ptr_eq(field)) {
        Some(slot) => slot.1 = value,
        None => statics.push((field.clone(), value)),
    }
}
