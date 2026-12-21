//! `Godot.StringName` — an interned, immutable name; here, reading one back as
//! a Rust `String`.
//!
//! A `StringName` is Godot's own interned-string handle, distinct from a .NET
//! `System.String`. Methods that return a name (e.g. [`node::get_name`]) hand
//! back a `StringName` object, so reading its text means calling `ToString` on
//! it to materialise a managed `string`, then marshalling that.
//!
//! [`node::get_name`]: super::node::get_name

use hao_runtime::{ClrObject, Result, Runtime};

use super::GodotType;

crate::binding::binding_class! {
    StringNameMethod on GodotType::StringName;
    instance to_string = "ToString" () -> string;
}

/// The name's text as a Rust `String`, or `None` when the handle is null.
pub fn to_string(rt: &Runtime, instance: usize) -> Result<Option<String>> {
    if instance == 0 {
        return Ok(None);
    }
    let text = TO_STRING.call_ptr(rt, &[instance as u64])?;
    if text.is_null() {
        return Ok(None);
    }
    // SAFETY: a non-null managed-string pointer the CLR just returned.
    rt.read_managed_string(unsafe { ClrObject::from_addr(text as usize) })
}
