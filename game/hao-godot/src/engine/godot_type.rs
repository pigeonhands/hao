//! [`GodotType`] — a [`TypeRegistry`](hao::TypeRegistry) for the `GodotSharp`
//! assembly's engine types.
//!
//! Every binding names its declaring type as a variant of this enum instead of a raw
//! `"Godot.Node"` string — whether declared with
//! [`binding_class!`](crate::binding::binding_class) (the `on` type) or
//! [`bindings!`](crate::bindings). The derive gives each variant a
//! `const fn full_name()` (`"Godot.Node"`) and `const fn module()` (`"GodotSharp"`),
//! which is exactly what a [`Binding`](crate::binding::Binding) — a `static` resolved
//! at first call — needs: the full type name and the assembly to look it up in, both
//! checked at compile time (a typo is now a build error, not a runtime failure).
//!
//! This is hao's custom-DLL registry (`#[registry(assembly = "..")]`) applied to a
//! real assembly: a game binding its own types declares the same kind of enum for its
//! assembly and uses it the same way.

use hao::TypeRegistry;

/// The `GodotSharp` engine types referenced by hao-godot's bindings.
///
/// `GodotType::Node.full_name() == "Godot.Node"` and
/// `GodotType::Node.module() == "GodotSharp"`, both usable in a `const`.
#[derive(TypeRegistry, Debug, Clone, Copy, PartialEq, Eq)]
#[registry(namespace = "Godot", assembly = "GodotSharp")]
pub enum GodotType {
    /// `Godot.GodotObject` — the base class of every engine object.
    GodotObject,
    /// `Godot.Node` — the scene-graph node base type.
    Node,
    /// `Godot.Node2D` — a 2D positioned node.
    Node2D,
    /// `Godot.Node3D` — a 3D positioned node.
    Node3D,
    /// `Godot.Engine` — global engine state and the main loop.
    Engine,
    /// `Godot.GD` — the global utility functions (`Print`, `PushError`, …).
    GD,
    /// `Godot.SceneTree` — the active scene tree (the main loop).
    SceneTree,
    /// `Godot.Control` — the base type for UI nodes.
    Control,
    /// `Godot.CanvasItem` — the base type for 2D drawable nodes.
    CanvasItem,
    /// `Godot.Window` — a top-level window/viewport.
    Window,
    /// `Godot.Viewport` — a rendering surface and input region.
    Viewport,
    /// `Godot.Camera2D` — a 2D camera.
    Camera2D,
    /// `Godot.Camera3D` — a 3D camera.
    Camera3D,
    /// `Godot.Texture2D` — a 2D texture resource.
    Texture2D,
    /// `Godot.AtlasTexture` — a texture that is a region of another texture.
    AtlasTexture,
    /// `Godot.Image` — CPU-side pixel data.
    Image,
    /// `Godot.AnimationPlayer` — plays back animations.
    AnimationPlayer,
    /// `Godot.Timer` — a countdown timer node.
    Timer,
    /// `Godot.Input` — the global input singleton.
    Input,
    /// `Godot.OS` — the operating-system singleton.
    OS,
    /// `Godot.Time` — the time singleton (tick counters).
    Time,
    /// `Godot.Performance` — runtime performance monitors.
    Performance,
    /// `Godot.DisplayServer` — the low-level display/windowing server.
    DisplayServer,
    /// `Godot.RenderingServer` — the low-level rendering server.
    RenderingServer,
    /// `Godot.Resource` — the base type for reference-counted resources.
    Resource,
    /// `Godot.ResourceLoader` — the resource-loading singleton.
    ResourceLoader,
    /// `Godot.StringName` — an interned, immutable string.
    StringName,
    /// `Godot.NodePath` — a pre-parsed path to a node or one of its properties.
    NodePath,
    /// `Godot.MainLoop` — the application main-loop base type.
    MainLoop,
    /// `Godot.World2D` — a 2D world (physics + visual space).
    World2D,
    /// `Godot.World3D` — a 3D world (physics + visual space).
    World3D,
    /// `Godot.Variant` — the engine's dynamic value type.
    #[registry(value_type)]
    Variant,
    /// `Godot.Vector2` — a 2-component float vector.
    #[registry(value_type)]
    Vector2,
    /// `Godot.Vector2I` — a 2-component integer vector.
    #[registry(value_type)]
    Vector2I,
    /// `Godot.Vector3` — a 3-component float vector.
    #[registry(value_type)]
    Vector3,
    /// `Godot.Rect2` — a 2D axis-aligned rectangle (float).
    #[registry(value_type)]
    Rect2,
    /// `Godot.Color` — an RGBA color.
    #[registry(value_type)]
    Color,
    /// `Godot.Rid` — a resource ID handle.
    #[registry(value_type)]
    Rid,
    /// `Godot.Error` — the engine's error enumeration.
    #[registry(value_type)]
    Error,
    /// `Godot.Key` — keyboard key codes.
    #[registry(value_type)]
    Key,
    /// `Godot.MouseButton` — mouse button identifiers.
    #[registry(value_type)]
    MouseButton,
    /// `Godot.Image.Format` — a nested enum of pixel formats.
    #[registry(name = "Format", nested_in = Image, value_type)]
    ImageFormat,
    /// `Godot.Input.MouseModeEnum` — a nested enum of mouse-capture modes.
    #[registry(name = "MouseModeEnum", nested_in = Input, value_type)]
    InputMouseModeEnum,
    /// `Godot.Node.InternalMode` — a nested enum controlling internal-child placement.
    #[registry(name = "InternalMode", nested_in = Node, value_type)]
    NodeInternalMode,
    /// `Godot.Performance.Monitor` — a nested enum of runtime monitors.
    #[registry(name = "Monitor", nested_in = Performance, value_type)]
    PerformanceMonitor,
    /// `Godot.ResourceLoader.CacheMode` — a nested enum of load cache modes.
    #[registry(name = "CacheMode", nested_in = ResourceLoader, value_type)]
    ResourceLoaderCacheMode,
}

#[cfg(test)]
mod tests {
    use super::GodotType;
    use hao::dotnet::entries::well_known::RegistryImport;
    use hao::dotnet::entries::TypeDefOrRef;
    use hao::prelude::*;

    /// A nested `GodotType` enum (e.g. `Image.Format`) imports as a `TypeRef` scoped
    /// to its enclosing type — full fidelity, not the earlier `i32` approximation.
    #[test]
    fn nested_enum_imports_scoped() {
        assert_eq!(GodotType::ImageFormat.full_name(), "Godot.Image/Format");
        let mut module = Module::new("GtTest", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let sig = RegistryImport::import_into(GodotType::ImageFormat, &mut module).unwrap();
        match sig
            .type_def_or_ref()
            .expect("value-type sig has a type ref")
        {
            TypeDefOrRef::TypeRef(r) => {
                let r = r.get();
                assert_eq!(r.name, "Format"); // nested name only
                assert_eq!(r.namespace, ""); // nested → empty namespace
            }
            other => panic!("expected a nested TypeRef, got {other:?}"),
        }
    }
}
