//! Godot's vector value types, laid out like GodotSharp's structs so they can
//! be passed to and returned from managed methods by value.
//!
//! GodotSharp is built with `real_t = float` by default, so `Godot.Vector2` and
//! `Godot.Vector3` hold `f32` components. A double-precision Godot build
//! (`real_t = double`) is not supported.

/// `Godot.Vector2`: a 2D vector of `f32`, e.g. a 2D position or scale.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq)]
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

/// `Godot.Vector2I`: a 2D vector of `i32`, e.g. a screen-pixel position or size.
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

/// `Godot.Vector3`: a 3D vector of `f32`, e.g. a 3D position or rotation.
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
    fn layouts_match_godotsharp() {
        // Godot.Vector2 { float X, Y } and Godot.Vector3 { float X, Y, Z }.
        assert_eq!(std::mem::size_of::<Vector2>(), 8);
        assert_eq!(std::mem::align_of::<Vector2>(), 4);
        assert_eq!(std::mem::size_of::<Vector3>(), 12);
        assert_eq!(std::mem::align_of::<Vector3>(), 4);
    }
}
