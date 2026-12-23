//! `Godot.GodotObject` — ToString, class, instance ID, meta.

use hao_runtime::{
    HandleCallArgument, HandleCallResult, HandleCallResultKind, ObjectHandle, Result, Runtime,
};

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

/// The object's text form.
pub fn to_string(rt: &Runtime, instance: usize) -> Result<Option<String>> {
    super::call_returning_string(rt, &TO_STRING, &[instance as u64])
}

/// The engine class name (e.g. `Node2D`); a C# script's own class doesn't
/// change it.
pub fn get_class(rt: &Runtime, instance: usize) -> Result<Option<String>> {
    super::call_returning_string(rt, &GET_CLASS, &[instance as u64])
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

/// As [`is_class`], with the object read out of its handle. The first call has
/// to come from a thread outside managed code.
pub(crate) fn handle_is_class(
    rt: &Runtime,
    object: &ObjectHandle,
    class_name: &str,
) -> Result<bool> {
    let is_class = IS_CLASS.resolve(rt)?;
    let class_name = rt.new_string_handle(class_name)?;
    let arguments = [
        HandleCallArgument::Handle(object),
        HandleCallArgument::Handle(&class_name),
    ];
    // SAFETY: `bool GodotObject.IsClass(string)`, on a `Godot.GodotObject`.
    let answer =
        unsafe { rt.call_with_handles(is_class, &arguments, HandleCallResultKind::Integer) }?;
    // A `bool` is the low byte; the rest of the register is anything.
    Ok(matches!(answer, HandleCallResult::Integer(value) if value as u8 != 0))
}

/// Whether `object` still refers to a live engine object. Godot frees objects
/// independently of their managed wrappers (e.g. on `QueueFree`), so a cached
/// pointer can outlive the object; this static guards a call against that.
pub fn is_instance_valid(rt: &Runtime, object: usize) -> Result<bool> {
    Ok(IS_INSTANCE_VALID.call1(rt, object as u64)? != 0)
}
