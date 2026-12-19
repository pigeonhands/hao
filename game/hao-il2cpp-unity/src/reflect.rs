//! Reflection roots for the `reflect` feature. See [`hao::reflect`](https://docs.rs/hao/latest/hao/reflect/index.html) for the
//! pattern. The overlay and binding handles hold engine pointers and are not
//! reflected; the plain-data types are.

use facet::{Facet, Shape};

/// The reflected data types: the Unity value types ([`Vector2`](crate::Vector2),
/// [`Vector3`](crate::Vector3), [`Color`](crate::Color),
/// [`Quaternion`](crate::Quaternion)), the active [`Scene`](crate::Scene) and the
/// GL draw [`Mode`](crate::gl::Mode).
pub fn roots() -> &'static [&'static Shape] {
    &[
        <crate::Vector2 as Facet>::SHAPE,
        <crate::Vector3 as Facet>::SHAPE,
        <crate::Color as Facet>::SHAPE,
        <crate::Quaternion as Facet>::SHAPE,
        <crate::Scene as Facet>::SHAPE,
        <crate::gl::Mode as Facet>::SHAPE,
    ]
}
