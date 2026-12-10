//! `Godot.SceneTree` — root window, quit, current scene, pause.

use std::ffi::c_void;

use hao_runtime::{Result, Runtime};

use super::GodotType;

crate::bindings! {
    GET_ROOT:          GodotType::SceneTree, "GetRoot"          0;
    QUIT:              GodotType::SceneTree, "Quit"             1;
    GET_CURRENT_SCENE: GodotType::SceneTree, "get_CurrentScene" 0;
    SET_CURRENT_SCENE: GodotType::SceneTree, "set_CurrentScene" 1;
    GET_PAUSED:        GodotType::SceneTree, "get_Paused"       0;
    SET_PAUSED:        GodotType::SceneTree, "set_Paused"       1;
    GET_NODE_COUNT:    GodotType::SceneTree, "GetNodeCount"     0;
}

/// The tree's root `Window`, parent of every scene.
pub fn get_root(rt: &Runtime, instance: usize) -> Result<*const c_void> {
    GET_ROOT.call_ptr(rt, &[instance as u64])
}

/// Ask the game to exit at the end of the frame.
pub fn quit(rt: &Runtime, instance: usize) -> Result<()> {
    // Quit(int exitCode = 0)
    QUIT.call2(rt, instance as u64, 0)?;
    Ok(())
}

/// The root node of the loaded scene, or null.
pub fn get_current_scene(rt: &Runtime, instance: usize) -> Result<*const c_void> {
    GET_CURRENT_SCENE.call_ptr(rt, &[instance as u64])
}

/// Make the node `scene` (already in the tree) the current scene.
pub fn set_current_scene(rt: &Runtime, instance: usize, scene: usize) -> Result<()> {
    SET_CURRENT_SCENE.call2(rt, instance as u64, scene as u64)?;
    Ok(())
}

/// Whether the tree is paused.
pub fn get_paused(rt: &Runtime, instance: usize) -> Result<bool> {
    Ok(GET_PAUSED.call1(rt, instance as u64)? != 0)
}

/// Pause or unpause the tree.
pub fn set_paused(rt: &Runtime, instance: usize, paused: bool) -> Result<()> {
    SET_PAUSED.call2(rt, instance as u64, paused as u64)?;
    Ok(())
}

/// How many nodes are in the tree.
pub fn get_node_count(rt: &Runtime, instance: usize) -> Result<i32> {
    Ok(GET_NODE_COUNT.call1(rt, instance as u64)? as i32)
}
