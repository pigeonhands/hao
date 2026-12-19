//! `Godot.Engine` — frame counts, main loop, editor hint.

use std::ffi::c_void;

use hao_runtime::{Result, Runtime};

use super::GodotType;

crate::binding::binding_class! {
    EngineMethod on GodotType::Engine;
    static get_process_frames = "GetProcessFrames" () -> u64;
    static get_physics_frames = "GetPhysicsFrames" () -> u64;
    static get_main_loop      = "GetMainLoop"      () -> { GodotType::MainLoop };
    static is_editor_hint     = "IsEditorHint"     () -> bool;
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
