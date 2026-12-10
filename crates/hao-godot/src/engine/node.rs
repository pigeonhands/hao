//! `Godot.Node` — name, parent, children, path, tree, find.

use std::ffi::c_void;

use hao_runtime::{Result, Runtime};

use super::GodotType;

crate::bindings! {
    GET_NAME:          GodotType::Node, "get_Name"        0;
    SET_NAME:          GodotType::Node, "set_Name"        1;
    GET_PARENT:        GodotType::Node, "GetParent"       0;
    GET_CHILD:         GodotType::Node, "GetChild"        2;
    GET_CHILD_COUNT:   GodotType::Node, "GetChildCount"   1;
    ADD_CHILD:         GodotType::Node, "AddChild"        3;
    REMOVE_CHILD:      GodotType::Node, "RemoveChild"     1;
    QUEUE_FREE:        GodotType::Node, "QueueFree"       0;
    GET_PATH:          GodotType::Node, "GetPath"         0;
    GET_TREE:          GodotType::Node, "GetTree"         0;
    IS_INSIDE_TREE:    GodotType::Node, "IsInsideTree"    0;
    GET_INDEX:         GodotType::Node, "GetIndex"        1;
    FIND_CHILD:        GodotType::Node, "FindChild"       3;
    GET_NODE_OR_NULL:  GodotType::Node, "GetNodeOrNull"   1;
    SET_PROCESS:       GodotType::Node, "SetProcess"      1;
    GET_OWNER:         GodotType::Node, "get_Owner"       0;
    IS_PROCESSING:     GodotType::Node, "IsProcessing"    0;
    PRINT_TREE:        GodotType::Node, "PrintTree"       0;
    PRINT_TREE_PRETTY: GodotType::Node, "PrintTreePretty" 0;
}

/// The node's name, as a managed `StringName` object.
pub fn get_name(rt: &Runtime, instance: usize) -> Result<*const c_void> {
    GET_NAME.call_ptr(rt, &[instance as u64])
}

/// The parent node, or null for the root or a node outside the tree.
pub fn get_parent(rt: &Runtime, instance: usize) -> Result<*const c_void> {
    GET_PARENT.call_ptr(rt, &[instance as u64])
}

/// The child at `idx`; negative indexes count from the end.
pub fn get_child(rt: &Runtime, instance: usize, idx: i32) -> Result<*const c_void> {
    // GetChild(int idx, bool includeInternal = false)
    GET_CHILD.call_ptr(rt, &[instance as u64, idx as u64, 0])
}

/// How many children the node has.
pub fn get_child_count(rt: &Runtime, instance: usize) -> Result<i32> {
    // GetChildCount(bool includeInternal = false)
    Ok(GET_CHILD_COUNT.call2(rt, instance as u64, 0)? as i32)
}

/// Add the node `child` as the last child.
pub fn add_child(rt: &Runtime, instance: usize, child: usize) -> Result<()> {
    // AddChild(Node node, bool forceReadableName = false,
    //          InternalMode internal = Disabled)
    ADD_CHILD.call_ptr(rt, &[instance as u64, child as u64, 0, 0])?;
    Ok(())
}

/// Detach `child` from this node without freeing it.
pub fn remove_child(rt: &Runtime, instance: usize, child: usize) -> Result<()> {
    REMOVE_CHILD.call2(rt, instance as u64, child as u64)?;
    Ok(())
}

/// Free the node (and its children) at the end of the current frame.
pub fn queue_free(rt: &Runtime, instance: usize) -> Result<()> {
    QUEUE_FREE.call1(rt, instance as u64)?;
    Ok(())
}

/// The node's absolute path in the tree, as a managed `NodePath` object.
pub fn get_path(rt: &Runtime, instance: usize) -> Result<*const c_void> {
    GET_PATH.call_ptr(rt, &[instance as u64])
}

/// The `SceneTree` the node is in, or null when it isn't in one.
pub fn get_tree(rt: &Runtime, instance: usize) -> Result<*const c_void> {
    GET_TREE.call_ptr(rt, &[instance as u64])
}

/// Whether the node is currently in a scene tree.
pub fn is_inside_tree(rt: &Runtime, instance: usize) -> Result<bool> {
    Ok(IS_INSIDE_TREE.call1(rt, instance as u64)? != 0)
}

/// The node's position among its parent's children.
pub fn get_index(rt: &Runtime, instance: usize) -> Result<i32> {
    // GetIndex(bool includeInternal = false)
    Ok(GET_INDEX.call2(rt, instance as u64, 0)? as i32)
}

/// The first descendant whose name matches `pattern` (a managed `string`,
/// `*` and `?` wildcards allowed), searching recursively and only nodes with
/// an owner, or null.
pub fn find_child(rt: &Runtime, instance: usize, pattern: usize) -> Result<*const c_void> {
    // FindChild(string pattern, bool recursive = true, bool owned = true)
    FIND_CHILD.call_ptr(rt, &[instance as u64, pattern as u64, 1, 1])
}

/// The node at `path` (a managed `NodePath`), relative to this node, or
/// null when there is none.
pub fn get_node_or_null(rt: &Runtime, instance: usize, path: usize) -> Result<*const c_void> {
    GET_NODE_OR_NULL.call_ptr(rt, &[instance as u64, path as u64])
}

/// Turn the node's per-frame `_Process` callback on or off.
pub fn set_process(rt: &Runtime, instance: usize, enable: bool) -> Result<()> {
    SET_PROCESS.call2(rt, instance as u64, enable as u64)?;
    Ok(())
}

/// Print the node's subtree to Godot's output, drawn as a tree.
pub fn print_tree_pretty(rt: &Runtime, instance: usize) -> Result<()> {
    PRINT_TREE_PRETTY.call1(rt, instance as u64)?;
    Ok(())
}
