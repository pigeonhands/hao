//! `Godot.Performance` — monitor values (FPS, memory, draw calls, …).

use hao_runtime::{Result, Runtime};

use super::GodotType;

/// `Godot.Performance`'s bound methods, with signatures from GodotSharp's
/// metadata (see [`GodotType`](super::GodotType)).
#[allow(clippy::enum_variant_names)]
#[derive(hao::MethodRegistry)]
#[registry(on = GodotType::Performance)]
enum PerformanceMethod {
    #[sig(static "GetMonitor" ({ GodotType::PerformanceMonitor }) -> f64)]
    GetMonitor,
}

crate::bindings! {
    GET_MONITOR: PerformanceMethod::GetMonitor;
}

/// A performance counter's current value; `monitor` is a
/// `Performance.Monitor` value (0 is FPS).
pub fn get_monitor(rt: &Runtime, monitor: u64) -> Result<f64> {
    GET_MONITOR.call_f64(rt, &[monitor])
}
