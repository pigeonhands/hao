//! `Godot.Performance` — monitor values (FPS, memory, draw calls, …).

use hao_runtime::{Result, Runtime};

use super::GodotType;

crate::binding::binding_class! {
    PerformanceMethod on GodotType::Performance;
    static get_monitor = "GetMonitor" ({ GodotType::PerformanceMonitor }) -> f64;
}

/// A performance counter's current value; `monitor` is a
/// `Performance.Monitor` value (0 is FPS).
pub fn get_monitor(rt: &Runtime, monitor: u64) -> Result<f64> {
    GET_MONITOR.call_f64(rt, &[monitor])
}
