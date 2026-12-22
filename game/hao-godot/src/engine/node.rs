//! `Godot.Node` — name, parent, children, path, tree, find.

use std::ffi::c_void;

use hao_runtime::{Result, Runtime};

use super::GodotType;

crate::binding::binding_class! {
    NodeMethod on GodotType::Node;
    instance get_name          = "get_Name"        () -> { GodotType::StringName };
    instance set_name          = "set_Name"        ({ GodotType::StringName }) -> void;
    instance get_parent        = "GetParent"       () -> { GodotType::Node };
    instance get_child         = "GetChild"        (i32, bool) -> { GodotType::Node };
    instance get_child_count   = "GetChildCount"   (bool) -> i32;
    instance add_child         = "AddChild"        ({ GodotType::Node }, bool, { GodotType::NodeInternalMode }) -> void;
    instance remove_child      = "RemoveChild"     ({ GodotType::Node }) -> void;
    instance queue_free        = "QueueFree"       () -> void;
    instance get_path          = "GetPath"         () -> { GodotType::NodePath };
    instance get_tree          = "GetTree"         () -> { GodotType::SceneTree };
    instance is_inside_tree    = "IsInsideTree"    () -> bool;
    instance get_index         = "GetIndex"        (bool) -> i32;
    instance find_child        = "FindChild"       (string, bool, bool) -> { GodotType::Node };
    instance get_node_or_null  = "GetNodeOrNull"   ({ GodotType::NodePath }) -> { GodotType::Node };
    instance set_process       = "SetProcess"      (bool) -> void;
    instance get_owner         = "get_Owner"       () -> { GodotType::Node };
    instance is_processing     = "IsProcessing"    () -> bool;
    instance print_tree        = "PrintTree"       () -> void;
    instance print_tree_pretty = "PrintTreePretty" () -> void;
}

/// The node's name, as a managed `StringName` object.
pub fn get_name(rt: &Runtime, instance: usize) -> Result<*const c_void> {
    GET_NAME.call_ptr(rt, &[instance as u64])
}

/// The node's name as a Rust `String`, or `None` when it has none. The
/// `StringName` that `get_Name` returns is rooted in a GC handle as it comes
/// back, and its text is copied out before the thread leaves managed code, so
/// the name's address is never held where the collector could move it.
///
/// The first call resolves the two methods, which a thread in cooperative GC
/// mode can't do; see [`warm_name_string`].
pub fn get_name_string(rt: &Runtime, instance: usize) -> Result<Option<String>> {
    if instance == 0 {
        return Ok(None);
    }
    let get_name = GET_NAME.resolve(rt)?;
    let to_string = super::string_name::TO_STRING.resolve(rt)?;
    // SAFETY: `StringName Node.get_Name()`, called on a `Godot.Node`.
    let name = unsafe { rt.call_returning_handle(get_name, &[instance as u64]) }?;
    if name.is_null() {
        return Ok(None);
    }
    // SAFETY: `string StringName.ToString()`, called on the name.
    unsafe { rt.call_on_handle_returning_string(to_string, &name, &[]) }
}

/// Resolves the methods behind [`get_name_string`]. Needed before the first
/// [`get_name_string`] made from a callback of
/// [`start_pump`](crate::lifecycle::start_pump), together with
/// [`Runtime::warm_try_call`](hao_runtime::Runtime::warm_try_call).
pub fn warm_name_string(rt: &Runtime) -> Result<()> {
    rt.resolve_all(&[&GET_NAME, &super::string_name::TO_STRING])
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
