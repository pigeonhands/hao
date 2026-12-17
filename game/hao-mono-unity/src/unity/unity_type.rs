//! The [`UnityType`] registry: common `UnityEngine` types, named once so
//! bindings resolve against them instead of raw strings.
//!
//! `UnityType::Transform.full_name()` is `"UnityEngine.Transform"` and
//! `.module()` is `"UnityEngine.CoreModule"`, both usable in a `const` — hao's
//! [`TypeRegistry`](hao::TypeRegistry) derive applied to the `UnityEngine`
//! namespace. Classes are bare variants; value types (structs) carry
//! `#[registry(value_type)]`.

/// Common `UnityEngine` types used by this crate's bindings and wrappers.
///
/// All live in `UnityEngine.CoreModule`. The full name is
/// `UnityEngine.<Variant>`; the derive provides `const fn full_name()` and
/// `const fn module()`.
#[derive(hao::TypeRegistry, Debug, Clone, Copy, PartialEq, Eq)]
#[registry(namespace = "UnityEngine", assembly = "UnityEngine.CoreModule")]
pub enum UnityType {
    /// `UnityEngine.Object` — the base class of every Unity object, with the
    /// managed `name`, `GetInstanceID`, `Destroy`, `DontDestroyOnLoad`.
    Object,
    /// `UnityEngine.GameObject` — a scene entity holding components.
    GameObject,
    /// `UnityEngine.Component` — the base class of everything attached to a
    /// `GameObject` (gives back its `transform`/`gameObject`).
    Component,
    /// `UnityEngine.Transform` — a component's position, rotation, scale and
    /// parent/child links.
    Transform,
    /// `UnityEngine.Behaviour` — a component that can be enabled/disabled.
    Behaviour,
    /// `UnityEngine.MonoBehaviour` — the base class of game scripts.
    MonoBehaviour,
    /// `UnityEngine.Time` — the time singleton (`time`, `deltaTime`,
    /// `timeScale`).
    Time,
    /// `UnityEngine.Texture` — the base class of every texture (`width`,
    /// `height`, `isReadable`).
    Texture,
    /// `UnityEngine.Texture2D` — a 2D image texture (`GetPixels32`,
    /// `ReadPixels`).
    Texture2D,
    /// `UnityEngine.RenderTexture` — a texture the GPU renders into
    /// (`GetTemporary`, `active`).
    RenderTexture,
    /// `UnityEngine.Graphics` — static GPU helpers (`Blit`).
    Graphics,
    /// `UnityEngine.Sprite` — a 2D image: a texture plus the rectangle it
    /// occupies (UI icons).
    Sprite,
    /// `UnityEngine.Rect` — x, y, width, height as `f32`.
    #[registry(value_type)]
    Rect,
    /// `UnityEngine.Vector3` — a 3-component `f32` vector (position, scale, …).
    #[registry(value_type)]
    Vector3,
    /// `UnityEngine.Quaternion` — a rotation as four `f32` components.
    #[registry(value_type)]
    Quaternion,
}
