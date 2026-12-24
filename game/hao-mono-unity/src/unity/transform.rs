//! `UnityEngine.Transform` — an object's position, rotation, scale and
//! parent/child links.

use hao_runtime::{Result, Runtime};

use super::UnityType;
use crate::Vector3;

hao_runtime::bindings! {
    GET_POSITION:    UnityType::Transform, "get_position"   0;
    SET_POSITION:    UnityType::Transform, "set_position"   1;
    GET_LOCAL_SCALE: UnityType::Transform, "get_localScale" 0;
    SET_LOCAL_SCALE: UnityType::Transform, "set_localScale" 1;
    GET_PARENT:      UnityType::Transform, "get_parent"     0;
}

/// A managed `UnityEngine.Transform`, held by object address.
#[repr(transparent)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Transform(pub(crate) usize);

impl Transform {
    /// Wrap a managed `Transform` address (0 is the null reference).
    ///
    /// # Safety
    /// `addr` is 0 or the address of a live object of this type (or of a
    /// subclass): the wrapper's methods call into the runtime with it.
    pub const unsafe fn from_addr(addr: usize) -> Self {
        Self(addr)
    }

    /// The managed object's address; 0 for the null reference.
    pub const fn addr(&self) -> usize {
        self.0
    }

    /// The object's world-space position.
    pub fn position(&self, rt: &Runtime) -> Result<Vector3> {
        GET_POSITION
            .call_f32x3(rt, self.0 as u64)
            .map(Vector3::from)
    }

    /// Set the object's world-space position.
    pub fn set_position(&self, rt: &Runtime, position: Vector3) -> Result<()> {
        SET_POSITION.call_with_f32x3(rt, self.0 as u64, position.into())
    }

    /// The object's scale relative to its parent.
    pub fn local_scale(&self, rt: &Runtime) -> Result<Vector3> {
        GET_LOCAL_SCALE
            .call_f32x3(rt, self.0 as u64)
            .map(Vector3::from)
    }

    /// Set the object's scale relative to its parent.
    pub fn set_local_scale(&self, rt: &Runtime, scale: Vector3) -> Result<()> {
        SET_LOCAL_SCALE.call_with_f32x3(rt, self.0 as u64, scale.into())
    }

    /// The parent transform, or a null [`Transform`] (address 0) at the root.
    pub fn parent(&self, rt: &Runtime) -> Result<Transform> {
        Ok(Transform(GET_PARENT.call1(rt, self.0 as u64)? as usize))
    }
}
