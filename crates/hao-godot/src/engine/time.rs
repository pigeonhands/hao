//! `Godot.Time` — tick counters.

use hao_runtime::{Result, Runtime};

use super::GodotType;

crate::bindings! {
    GET_TICKS_MSEC: GodotType::Time, "GetTicksMsec" 0;
    GET_TICKS_USEC: GodotType::Time, "GetTicksUsec" 0;
}

/// Milliseconds since the engine started.
pub fn get_ticks_msec(rt: &Runtime) -> Result<u64> {
    GET_TICKS_MSEC.call0(rt)
}

/// Microseconds since the engine started.
pub fn get_ticks_usec(rt: &Runtime) -> Result<u64> {
    GET_TICKS_USEC.call0(rt)
}
