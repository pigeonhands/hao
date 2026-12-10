//! `Godot.GodotObject` — ToString, class, instance ID, meta.

use std::ffi::c_void;

use hao_runtime::{Result, Runtime};

use super::GodotType;

crate::bindings! {
    TO_STRING:       GodotType::GodotObject, "ToString"      0;
    GET_CLASS:       GodotType::GodotObject, "GetClass"      0;
    GET_INSTANCE_ID: GodotType::GodotObject, "GetInstanceId" 0;
    IS_CLASS:        GodotType::GodotObject, "IsClass"       1;
    SET_META:        GodotType::GodotObject, "SetMeta"       2;
    GET_META:        GodotType::GodotObject, "GetMeta"       2;
    HAS_META:        GodotType::GodotObject, "HasMeta"       1;
}

/// The object's text form, as a managed `string`.
pub fn to_string(rt: &Runtime, instance: usize) -> Result<*const c_void> {
    TO_STRING.call_ptr(rt, &[instance as u64])
}

/// The engine class name (e.g. `Node2D`), as a managed `string`; a C#
/// script's own class doesn't change it.
pub fn get_class(rt: &Runtime, instance: usize) -> Result<*const c_void> {
    GET_CLASS.call_ptr(rt, &[instance as u64])
}

/// The object's unique instance ID, stable for its lifetime.
pub fn get_instance_id(rt: &Runtime, instance: usize) -> Result<u64> {
    GET_INSTANCE_ID.call1(rt, instance as u64)
}

/// Whether the object is of engine class `class_name` (a managed `string`)
/// or inherits from it.
pub fn is_class(rt: &Runtime, instance: usize, class_name: usize) -> Result<bool> {
    Ok(IS_CLASS.call2(rt, instance as u64, class_name as u64)? != 0)
}
