//! `Godot.AnimationPlayer` — play/stop, speed scale.

use std::ffi::c_void;

use hao_runtime::{Result, Runtime};

use super::GodotType;

crate::bindings! {
    PLAY:            GodotType::AnimationPlayer, "Play"                 4;
    STOP:            GodotType::AnimationPlayer, "Stop"                 1;
    IS_PLAYING:      GodotType::AnimationPlayer, "IsPlaying"            0;
    GET_CURRENT:     GodotType::AnimationPlayer, "get_CurrentAnimation" 0;
    SET_CURRENT:     GodotType::AnimationPlayer, "set_CurrentAnimation" 1;
    GET_SPEED_SCALE: GodotType::AnimationPlayer, "get_SpeedScale"       0;
    SET_SPEED_SCALE: GodotType::AnimationPlayer, "set_SpeedScale"       1;
}

/// Play the current animation from where it stopped (or the autoplay one).
pub fn play(rt: &Runtime, instance: usize) -> Result<()> {
    // Play(StringName name = null, double customBlend = -1,
    //      float customSpeed = 1, bool fromEnd = false): the two floats go in
    // vector registers, so call through a typed pointer.
    type Play = unsafe extern "C" fn(u64, u64, f64, f32, u64);
    let ptr = PLAY.resolve(rt)?;
    unsafe { std::mem::transmute::<usize, Play>(ptr)(instance as u64, 0, -1.0, 1.0, 0) };
    Ok(())
}

/// Stop playback and reset to the start of the animation.
pub fn stop(rt: &Runtime, instance: usize) -> Result<()> {
    // Stop(bool keepState = false)
    STOP.call2(rt, instance as u64, 0)?;
    Ok(())
}

/// Whether an animation is playing.
pub fn is_playing(rt: &Runtime, instance: usize) -> Result<bool> {
    Ok(IS_PLAYING.call1(rt, instance as u64)? != 0)
}

/// The playing animation's name, as a managed `string`; empty when none.
pub fn get_current_animation(rt: &Runtime, instance: usize) -> Result<*const c_void> {
    GET_CURRENT.call_ptr(rt, &[instance as u64])
}

/// Playback speed multiplier; 1.0 is normal speed.
pub fn get_speed_scale(rt: &Runtime, instance: usize) -> Result<f32> {
    GET_SPEED_SCALE.call_f32(rt, instance as u64)
}

/// Set the playback speed multiplier; negative values play backwards.
pub fn set_speed_scale(rt: &Runtime, instance: usize, scale: f32) -> Result<()> {
    SET_SPEED_SCALE.call_with_f32(rt, instance as u64, scale)
}
