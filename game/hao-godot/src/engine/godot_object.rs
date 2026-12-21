//! `Godot.GodotObject` — ToString, class, instance ID, meta.

use std::ffi::c_void;

use hao_runtime::{Result, Runtime};

use super::GodotType;

crate::binding::binding_class! {
    GodotObjectMethod on GodotType::GodotObject;
    instance to_string       = "ToString"      () -> string;
    instance get_class       = "GetClass"      () -> string;
    instance get_instance_id = "GetInstanceId" () -> u64;
    instance is_class        = "IsClass"       (string) -> bool;
    instance set_meta        = "SetMeta"       ({ GodotType::StringName }, { GodotType::Variant }) -> void;
    instance get_meta        = "GetMeta"       ({ GodotType::StringName }, { GodotType::Variant }) -> { GodotType::Variant };
    instance has_meta        = "HasMeta"       ({ GodotType::StringName }) -> bool;
    static   is_instance_valid = "IsInstanceValid" ({ GodotType::GodotObject }) -> bool;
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

/// Whether `object` still refers to a live engine object. Godot frees objects
/// independently of their managed wrappers (e.g. on `QueueFree`), so a cached
/// pointer can outlive the object; this static guards a call against that.
pub fn is_instance_valid(rt: &Runtime, object: usize) -> Result<bool> {
    Ok(IS_INSTANCE_VALID.call1(rt, object as u64)? != 0)
}
