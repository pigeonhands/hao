//! `Godot.Node` — name, parent, children, path, tree, find.

use std::ffi::c_void;

use hao_runtime::{Result, Runtime};

use super::GodotType;

/// `Godot.Node`'s bound methods, with signatures from GodotSharp's
/// metadata (see [`GodotType`](super::GodotType)).
#[allow(clippy::enum_variant_names)]
#[derive(hao::MethodRegistry)]
#[registry(on = GodotType::Node)]
enum NodeMethod {
    #[sig(instance "get_Name" () -> { GodotType::StringName })]
    GetName,
    #[sig(instance "set_Name" ({ GodotType::StringName }) -> void)]
    SetName,
    #[sig(instance "GetParent" () -> { GodotType::Node })]
    GetParent,
    #[sig(instance "GetChild" (i32, bool) -> { GodotType::Node })]
    GetChild,
    #[sig(instance "GetChildCount" (bool) -> i32)]
    GetChildCount,
    #[sig(instance "AddChild" ({ GodotType::Node }, bool, { GodotType::NodeInternalMode }) -> void)]
    AddChild,
    #[sig(instance "RemoveChild" ({ GodotType::Node }) -> void)]
    RemoveChild,
    #[sig(instance "QueueFree" () -> void)]
    QueueFree,
    #[sig(instance "GetPath" () -> { GodotType::NodePath })]
    GetPath,
    #[sig(instance "GetTree" () -> { GodotType::SceneTree })]
    GetTree,
    #[sig(instance "IsInsideTree" () -> bool)]
    IsInsideTree,
    #[sig(instance "GetIndex" (bool) -> i32)]
    GetIndex,
    #[sig(instance "FindChild" (string, bool, bool) -> { GodotType::Node })]
    FindChild,
    #[sig(instance "GetNodeOrNull" ({ GodotType::NodePath }) -> { GodotType::Node })]
    GetNodeOrNull,
    #[sig(instance "SetProcess" (bool) -> void)]
    SetProcess,
    #[sig(instance "get_Owner" () -> { GodotType::Node })]
    GetOwner,
    #[sig(instance "IsProcessing" () -> bool)]
    IsProcessing,
    #[sig(instance "PrintTree" () -> void)]
    PrintTree,
    #[sig(instance "PrintTreePretty" () -> void)]
    PrintTreePretty,
}

crate::bindings! {
    GET_NAME: NodeMethod::GetName;
    SET_NAME: NodeMethod::SetName;
    GET_PARENT: NodeMethod::GetParent;
    GET_CHILD: NodeMethod::GetChild;
    GET_CHILD_COUNT: NodeMethod::GetChildCount;
    ADD_CHILD: NodeMethod::AddChild;
    REMOVE_CHILD: NodeMethod::RemoveChild;
    QUEUE_FREE: NodeMethod::QueueFree;
    GET_PATH: NodeMethod::GetPath;
    GET_TREE: NodeMethod::GetTree;
    IS_INSIDE_TREE: NodeMethod::IsInsideTree;
    GET_INDEX: NodeMethod::GetIndex;
    FIND_CHILD: NodeMethod::FindChild;
    GET_NODE_OR_NULL: NodeMethod::GetNodeOrNull;
    SET_PROCESS: NodeMethod::SetProcess;
    GET_OWNER: NodeMethod::GetOwner;
    IS_PROCESSING: NodeMethod::IsProcessing;
    PRINT_TREE: NodeMethod::PrintTree;
    PRINT_TREE_PRETTY: NodeMethod::PrintTreePretty;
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
