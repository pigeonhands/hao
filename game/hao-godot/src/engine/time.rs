//! `Godot.Time` — tick counters.

use hao_runtime::{Result, Runtime};

use super::GodotType;

crate::binding::binding_class! {
    TimeMethod on GodotType::Time;
    static get_ticks_msec = "GetTicksMsec" () -> u64;
    static get_ticks_usec = "GetTicksUsec" () -> u64;
}

/// Milliseconds since the engine started.
pub fn get_ticks_msec(rt: &Runtime) -> Result<u64> {
    GET_TICKS_MSEC.call0(rt)
}

/// Microseconds since the engine started.
pub fn get_ticks_usec(rt: &Runtime) -> Result<u64> {
    GET_TICKS_USEC.call0(rt)
}
