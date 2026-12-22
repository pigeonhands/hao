//! `Godot.StringName` — an interned, immutable name; here, reading one back as
//! a Rust `String`.
//!
//! A `StringName` is Godot's own interned-string handle, distinct from a .NET
//! `System.String`. Methods that return a name (e.g. [`node::get_name`]) hand
//! back a `StringName` object, so reading its text means calling `ToString` on
//! it and copying the resulting `string` out, which [`to_string`] does before
//! the thread leaves managed code.
//!
//! [`node::get_name`]: super::node::get_name

use hao_runtime::{Result, Runtime};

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
    super::call_returning_string(rt, &TO_STRING, &[instance as u64])
}
