//! `Godot.OS` — platform name, process ID.

use hao_runtime::{Result, Runtime};

use super::GodotType;

crate::binding::binding_class! {
    OSMethod on GodotType::OS;
    static get_name       = "GetName"      () -> string;
    static get_process_id = "GetProcessId" () -> i32;
}

/// The OS name (e.g. `"Linux"`, `"Windows"`).
pub fn get_name(rt: &Runtime) -> Result<Option<String>> {
    super::call_returning_string(rt, &GET_NAME, &[])
}

/// The game process's ID.
pub fn get_process_id(rt: &Runtime) -> Result<i64> {
    Ok(GET_PROCESS_ID.call0(rt)? as i64)
}
