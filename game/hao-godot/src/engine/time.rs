//! `Godot.Time` — tick counters.

use hao_runtime::{Result, Runtime};

use super::GodotType;

/// `Godot.Time`'s bound methods, with signatures from GodotSharp's
/// metadata (see [`GodotType`](super::GodotType)).
#[allow(clippy::enum_variant_names)]
#[derive(hao::MethodRegistry)]
#[registry(on = GodotType::Time)]
enum TimeMethod {
    #[sig(static "GetTicksMsec" () -> u64)]
    GetTicksMsec,
    #[sig(static "GetTicksUsec" () -> u64)]
    GetTicksUsec,
}

crate::bindings! {
    GET_TICKS_MSEC: TimeMethod::GetTicksMsec;
    GET_TICKS_USEC: TimeMethod::GetTicksUsec;
}

/// Milliseconds since the engine started.
pub fn get_ticks_msec(rt: &Runtime) -> Result<u64> {
    GET_TICKS_MSEC.call0(rt)
}

/// Microseconds since the engine started.
pub fn get_ticks_usec(rt: &Runtime) -> Result<u64> {
    GET_TICKS_USEC.call0(rt)
}
