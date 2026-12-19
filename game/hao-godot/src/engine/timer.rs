//! `Godot.Timer` — start/stop, wait time, one-shot.

use hao_runtime::{Result, Runtime};

use super::GodotType;

crate::binding::binding_class! {
    TimerMethod on GodotType::Timer;
    instance start         = "Start"         (f64) -> void;
    instance stop          = "Stop"          () -> void;
    instance is_stopped    = "IsStopped"     () -> bool;
    instance get_wait_time = "get_WaitTime"  () -> f64;
    instance set_wait_time = "set_WaitTime"  (f64) -> void;
    instance get_time_left = "get_TimeLeft"  () -> f64;
    instance get_one_shot  = "get_OneShot"   () -> bool;
    instance set_one_shot  = "set_OneShot"   (bool) -> void;
    instance get_autostart = "get_Autostart" () -> bool;
    instance set_autostart = "set_Autostart" (bool) -> void;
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
