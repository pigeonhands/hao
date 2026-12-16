//! `Godot.AnimationPlayer` — play/stop, speed scale.

use std::ffi::c_void;

use hao_runtime::{Result, Runtime};

use super::GodotType;

/// `Godot.AnimationPlayer`'s bound methods, with signatures from GodotSharp's
/// metadata (see [`GodotType`](super::GodotType)).
#[allow(clippy::enum_variant_names)]
#[derive(hao::MethodRegistry)]
#[registry(on = GodotType::AnimationPlayer)]
enum AnimationPlayerMethod {
    #[sig(instance "Play" ({ GodotType::StringName }, f64, f32, bool) -> void)]
    Play,
    #[sig(instance "Stop" (bool) -> void)]
    Stop,
    #[sig(instance "IsPlaying" () -> bool)]
    IsPlaying,
    #[sig(instance "get_CurrentAnimation" () -> string)]
    GetCurrent,
    #[sig(instance "set_CurrentAnimation" (string) -> void)]
    SetCurrent,
    #[sig(instance "get_SpeedScale" () -> f32)]
    GetSpeedScale,
    #[sig(instance "set_SpeedScale" (f32) -> void)]
    SetSpeedScale,
}

crate::bindings! {
    PLAY: AnimationPlayerMethod::Play;
    STOP: AnimationPlayerMethod::Stop;
    IS_PLAYING: AnimationPlayerMethod::IsPlaying;
    GET_CURRENT: AnimationPlayerMethod::GetCurrent;
    SET_CURRENT: AnimationPlayerMethod::SetCurrent;
    GET_SPEED_SCALE: AnimationPlayerMethod::GetSpeedScale;
    SET_SPEED_SCALE: AnimationPlayerMethod::SetSpeedScale;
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
