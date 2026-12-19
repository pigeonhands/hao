//! `Godot.AnimationPlayer` — play/stop, speed scale.

use std::ffi::c_void;

use hao_runtime::{Result, Runtime};

use super::GodotType;

crate::binding::binding_class! {
    AnimationPlayerMethod on GodotType::AnimationPlayer;
    instance play            = "Play"                 ({ GodotType::StringName }, f64, f32, bool) -> void;
    instance stop            = "Stop"                 (bool) -> void;
    instance is_playing      = "IsPlaying"            () -> bool;
    instance get_current     = "get_CurrentAnimation" () -> string;
    instance set_current     = "set_CurrentAnimation" (string) -> void;
    instance get_speed_scale = "get_SpeedScale"       () -> f32;
    instance set_speed_scale = "set_SpeedScale"       (f32) -> void;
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
