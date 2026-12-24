//! Reflection roots for the `reflect` feature. See [`hao::reflect`](https://docs.rs/hao/latest/hao/reflect/index.html) for the
//! pattern.

use facet::{Facet, Shape};

/// The reflected entry-point shapes: the runtime's
/// ([`hao_runtime::reflect::roots`]) and this crate's own.
pub fn roots() -> Vec<&'static Shape> {
    let mut roots = hao_runtime::reflect::roots();
    roots.push(<crate::Vector2 as Facet>::SHAPE);
    roots
}
