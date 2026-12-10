//! `Godot.GodotObject` — ToString, class, instance ID, meta.

use std::ffi::c_void;

use hao_runtime::{Result, Runtime};

use super::GodotType;

/// `Godot.GodotObject`'s bound methods, with signatures from GodotSharp's
/// metadata (see [`GodotType`](super::GodotType)).
#[allow(clippy::enum_variant_names)]
#[derive(hao::MethodRegistry)]
#[registry(on = GodotType::GodotObject)]
enum GodotObjectMethod {
    #[sig(instance "ToString" () -> string)]
    ToString,
    #[sig(instance "GetClass" () -> string)]
    GetClass,
    #[sig(instance "GetInstanceId" () -> u64)]
    GetInstanceId,
    #[sig(instance "IsClass" (string) -> bool)]
    IsClass,
    #[sig(instance "SetMeta" ({ GodotType::StringName }, { GodotType::Variant }) -> void)]
    SetMeta,
    #[sig(instance "GetMeta" ({ GodotType::StringName }, { GodotType::Variant }) -> { GodotType::Variant })]
    GetMeta,
    #[sig(instance "HasMeta" ({ GodotType::StringName }) -> bool)]
    HasMeta,
}

crate::bindings! {
    TO_STRING: GodotObjectMethod::ToString;
    GET_CLASS: GodotObjectMethod::GetClass;
    GET_INSTANCE_ID: GodotObjectMethod::GetInstanceId;
    IS_CLASS: GodotObjectMethod::IsClass;
    SET_META: GodotObjectMethod::SetMeta;
    GET_META: GodotObjectMethod::GetMeta;
    HAS_META: GodotObjectMethod::HasMeta;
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
