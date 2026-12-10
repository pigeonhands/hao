//! `Godot.OS` — platform name, process ID.

use std::ffi::c_void;

use hao_runtime::{Result, Runtime};

use super::GodotType;

/// `Godot.OS`'s bound methods, with signatures from GodotSharp's
/// metadata (see [`GodotType`](super::GodotType)).
#[allow(clippy::enum_variant_names)]
#[derive(hao::MethodRegistry)]
#[registry(on = GodotType::OS)]
enum OSMethod {
    #[sig(static "GetName" () -> string)]
    GetName,
    #[sig(static "GetProcessId" () -> i32)]
    GetProcessId,
}

crate::bindings! {
    GET_NAME: OSMethod::GetName;
    GET_PROCESS_ID: OSMethod::GetProcessId;
}

/// The OS name (e.g. `"Linux"`, `"Windows"`), as a managed `string`.
pub fn get_name(rt: &Runtime) -> Result<*const c_void> {
    GET_NAME.call_ptr(rt, &[])
}

/// The game process's ID.
pub fn get_process_id(rt: &Runtime) -> Result<i64> {
    Ok(GET_PROCESS_ID.call0(rt)? as i64)
}
