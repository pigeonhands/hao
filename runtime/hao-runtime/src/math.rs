//! Small vector value types laid out like their managed counterparts, so they
//! can be passed to and returned from managed methods by value.
//!
//! Both .NET engines that ride on [`Runtime`](crate::Runtime) use these exact
//! `#[repr(C)]` layouts: `Godot.Vector2`/`Godot.Vector3` (GodotSharp is built
//! with `real_t = float`) and `UnityEngine.Vector2`/`UnityEngine.Vector3` are
//! all packed `f32` structs, and `Vector2I` matches an `{ int X, Y }` pair.
//! Keeping them here lets [`binding`](crate::binding)'s typed calls return a
//! struct-by-value result without a per-engine copy.

/// A 2D vector of `f32`, matching a managed `{ float X, Y }` struct
/// (`Godot.Vector2`, `UnityEngine.Vector2`).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct Vector2 {
    /// The X component.
    pub x: f32,
    /// The Y component.
    pub y: f32,
}

impl Vector2 {
    /// A vector with the given components.
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }
}

/// A 2D vector of `i32`, matching a managed `{ int X, Y }` struct
/// (`Godot.Vector2I`), e.g. a screen-pixel position or size.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Vector2I {
    /// The X component.
    pub x: i32,
    /// The Y component.
    pub y: i32,
}

impl Vector2I {
    /// A vector with the given components.
    pub const fn new(x: i32, y: i32) -> Self {
        Self { x, y }
    }
}

/// A 3D vector of `f32`, matching a managed `{ float X, Y, Z }` struct
/// (`Godot.Vector3`, `UnityEngine.Vector3`), e.g. a 3D position or rotation.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Vector3 {
    /// The X component.
    pub x: f32,
    /// The Y component.
    pub y: f32,
    /// The Z component.
    pub z: f32,
}

impl Vector3 {
    /// A vector with the given components.
    pub const fn new(x: f32, y: f32, z: f32) -> Self {
        Self { x, y, z }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layouts_match_managed_structs() {
        // { float X, Y } and { float X, Y, Z }, packed.
        assert_eq!(std::mem::size_of::<Vector2>(), 8);
        assert_eq!(std::mem::align_of::<Vector2>(), 4);
        assert_eq!(std::mem::size_of::<Vector3>(), 12);
        assert_eq!(std::mem::align_of::<Vector3>(), 4);
        assert_eq!(std::mem::size_of::<Vector2I>(), 8);
    }
}
