//! `Godot.Timer` — start/stop, wait time, one-shot.

use hao_runtime::{Result, Runtime};

use super::GodotType;

crate::bindings! {
    START:         GodotType::Timer, "Start"         1;
    STOP:          GodotType::Timer, "Stop"          0;
    IS_STOPPED:    GodotType::Timer, "IsStopped"     0;
    GET_WAIT_TIME: GodotType::Timer, "get_WaitTime"  0;
    SET_WAIT_TIME: GodotType::Timer, "set_WaitTime"  1;
    GET_TIME_LEFT: GodotType::Timer, "get_TimeLeft"  0;
    GET_ONE_SHOT:  GodotType::Timer, "get_OneShot"   0;
    SET_ONE_SHOT:  GodotType::Timer, "set_OneShot"   1;
    GET_AUTOSTART: GodotType::Timer, "get_Autostart" 0;
    SET_AUTOSTART: GodotType::Timer, "set_Autostart" 1;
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
