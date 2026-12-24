//! Godot's vector types, laid out like GodotSharp's (built with `real_t = float`).

/// `Godot.Vector2`: a 2D position, size or scale. Y points down.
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

impl From<[f32; 2]> for Vector2 {
    fn from([x, y]: [f32; 2]) -> Self {
        Self { x, y }
    }
}

impl From<Vector2> for [f32; 2] {
    fn from(vector: Vector2) -> Self {
        [vector.x, vector.y]
    }
}

/// `Godot.Vector2I`: a position or size in whole pixels.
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

/// `Godot.Vector3`: a 3D position, rotation or scale.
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

impl From<[f32; 3]> for Vector3 {
    fn from([x, y, z]: [f32; 3]) -> Self {
        Self { x, y, z }
    }
}

impl From<Vector3> for [f32; 3] {
    fn from(vector: Vector3) -> Self {
        [vector.x, vector.y, vector.z]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layouts_match_the_managed_structs() {
        // Packed: a field read by address relies on it.
        assert_eq!((size_of::<Vector2>(), align_of::<Vector2>()), (8, 4));
        assert_eq!((size_of::<Vector3>(), align_of::<Vector3>()), (12, 4));
        assert_eq!((size_of::<Vector2I>(), align_of::<Vector2I>()), (8, 4));
    }

    #[test]
    fn a_vector_and_its_components_keep_their_order() {
        assert_eq!(Vector2::from([1.0, 2.0]), Vector2::new(1.0, 2.0));
        assert_eq!(<[f32; 2]>::from(Vector2::new(1.0, 2.0)), [1.0, 2.0]);
        assert_eq!(Vector3::from([1.0, 2.0, 3.0]), Vector3::new(1.0, 2.0, 3.0));
        assert_eq!(
            <[f32; 3]>::from(Vector3::new(1.0, 2.0, 3.0)),
            [1.0, 2.0, 3.0]
        );
    }
}
