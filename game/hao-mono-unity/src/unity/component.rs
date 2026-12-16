//! `UnityEngine.Component` — the base of everything attached to a `GameObject`.

use hao_runtime::{Result, Runtime};

use super::{GameObject, Transform, UnityType};

crate::bindings! {
    GET_TRANSFORM:   UnityType::Component, "get_transform"  0;
    GET_GAME_OBJECT: UnityType::Component, "get_gameObject" 0;
}

/// A managed `UnityEngine.Component`, held by object address.
#[repr(transparent)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Component(pub usize);

impl Component {
    /// Wrap a managed `Component` address (0 is the null reference).
    pub const fn from_addr(addr: usize) -> Self {
        Self(addr)
    }

    /// The [`Transform`] attached to the same `GameObject`.
    pub fn transform(&self, rt: &Runtime) -> Result<Transform> {
        Ok(Transform(GET_TRANSFORM.call1(rt, self.0 as u64)? as usize))
    }

    /// The [`GameObject`] this component is attached to.
    pub fn game_object(&self, rt: &Runtime) -> Result<GameObject> {
        Ok(GameObject(
            GET_GAME_OBJECT.call1(rt, self.0 as u64)? as usize
        ))
    }
}
