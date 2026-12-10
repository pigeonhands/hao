//! `Godot.Performance` — monitor values (FPS, memory, draw calls, …).

use hao_runtime::{Result, Runtime};

use super::GodotType;

crate::bindings! {
    GET_MONITOR: GodotType::Performance, "GetMonitor" 1;
}

/// A performance counter's current value; `monitor` is a
/// `Performance.Monitor` value (0 is FPS).
pub fn get_monitor(rt: &Runtime, monitor: u64) -> Result<f64> {
    GET_MONITOR.call_f64(rt, &[monitor])
}
