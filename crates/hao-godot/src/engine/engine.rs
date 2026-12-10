//! `Godot.Engine` — frame counts, main loop, editor hint.

use std::ffi::c_void;

use hao_runtime::{Result, Runtime};

use super::GodotType;

crate::bindings! {
    GET_PROCESS_FRAMES:  GodotType::Engine, "GetProcessFrames"  0;
    GET_PHYSICS_FRAMES:  GodotType::Engine, "GetPhysicsFrames"  0;
    GET_MAIN_LOOP:       GodotType::Engine, "GetMainLoop"       0;
    IS_EDITOR_HINT:      GodotType::Engine, "IsEditorHint"      0;
}

/// Process (idle) frames run since the game started.
pub fn get_process_frames(rt: &Runtime) -> Result<u64> {
    GET_PROCESS_FRAMES.call0(rt)
}

/// Physics frames run since the game started.
pub fn get_physics_frames(rt: &Runtime) -> Result<u64> {
    GET_PHYSICS_FRAMES.call0(rt)
}

/// The main loop object, which in a normal game is the `SceneTree`; the
/// starting point for reaching any node.
pub fn get_main_loop(rt: &Runtime) -> Result<*const c_void> {
    GET_MAIN_LOOP.call_ptr(rt, &[])
}

/// Whether the code is running inside the Godot editor rather than a game.
pub fn is_editor_hint(rt: &Runtime) -> Result<bool> {
    Ok(IS_EDITOR_HINT.call0(rt)? != 0)
}
