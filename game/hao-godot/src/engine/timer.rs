//! `Godot.Timer` — start/stop, wait time, one-shot.

use hao_runtime::{Result, Runtime};

use super::GodotType;

/// `Godot.Timer`'s bound methods, with signatures from GodotSharp's
/// metadata (see [`GodotType`](super::GodotType)).
#[allow(clippy::enum_variant_names)]
#[derive(hao::MethodRegistry)]
#[registry(on = GodotType::Timer)]
enum TimerMethod {
    #[sig(instance "Start" (f64) -> void)]
    Start,
    #[sig(instance "Stop" () -> void)]
    Stop,
    #[sig(instance "IsStopped" () -> bool)]
    IsStopped,
    #[sig(instance "get_WaitTime" () -> f64)]
    GetWaitTime,
    #[sig(instance "set_WaitTime" (f64) -> void)]
    SetWaitTime,
    #[sig(instance "get_TimeLeft" () -> f64)]
    GetTimeLeft,
    #[sig(instance "get_OneShot" () -> bool)]
    GetOneShot,
    #[sig(instance "set_OneShot" (bool) -> void)]
    SetOneShot,
    #[sig(instance "get_Autostart" () -> bool)]
    GetAutostart,
    #[sig(instance "set_Autostart" (bool) -> void)]
    SetAutostart,
}

crate::bindings! {
    START: TimerMethod::Start;
    STOP: TimerMethod::Stop;
    IS_STOPPED: TimerMethod::IsStopped;
    GET_WAIT_TIME: TimerMethod::GetWaitTime;
    SET_WAIT_TIME: TimerMethod::SetWaitTime;
    GET_TIME_LEFT: TimerMethod::GetTimeLeft;
    GET_ONE_SHOT: TimerMethod::GetOneShot;
    SET_ONE_SHOT: TimerMethod::SetOneShot;
    GET_AUTOSTART: TimerMethod::GetAutostart;
    SET_AUTOSTART: TimerMethod::SetAutostart;
}

/// Start (or restart) the timer with its wait time.
pub fn start(rt: &Runtime, instance: usize) -> Result<()> {
    // Start(double timeSec = -1); a negative time keeps the wait time.
    START.call_with_f64(rt, instance as u64, -1.0)
}

/// Stop the timer.
pub fn stop(rt: &Runtime, instance: usize) -> Result<()> {
    STOP.call1(rt, instance as u64)?;
    Ok(())
}

/// Whether the timer is stopped.
pub fn is_stopped(rt: &Runtime, instance: usize) -> Result<bool> {
    Ok(IS_STOPPED.call1(rt, instance as u64)? != 0)
}

/// Seconds left before the timer fires.
pub fn get_time_left(rt: &Runtime, instance: usize) -> Result<f64> {
    GET_TIME_LEFT.call_f64(rt, &[instance as u64])
}
