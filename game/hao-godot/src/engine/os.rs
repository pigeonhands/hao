//! `Godot.OS` — platform name, process ID.

use std::ffi::c_void;

use hao_runtime::{Result, Runtime};

use super::GodotType;

crate::binding::binding_class! {
    OSMethod on GodotType::OS;
    static get_name       = "GetName"      () -> string;
    static get_process_id = "GetProcessId" () -> i32;
}

/// The OS name (e.g. `"Linux"`, `"Windows"`), as a managed `string`.
pub fn get_name(rt: &Runtime) -> Result<*const c_void> {
    GET_NAME.call_ptr(rt, &[])
}

/// The game process's ID.
pub fn get_process_id(rt: &Runtime) -> Result<i64> {
    Ok(GET_PROCESS_ID.call0(rt)? as i64)
}
