//! `UnityEngine.GameObject` — a scene entity holding components.

use hao_runtime::{Result, Runtime};

use super::{Transform, UnityType};

hao_runtime::bindings! {
    GET_TRANSFORM:   UnityType::GameObject, "get_transform"   0;
    SET_ACTIVE:      UnityType::GameObject, "SetActive"       1;
    GET_ACTIVE_SELF: UnityType::GameObject, "get_activeSelf"  0;
}

/// A managed `UnityEngine.GameObject`, held by object address.
#[repr(transparent)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GameObject(pub(crate) usize);

impl GameObject {
    /// Wrap a managed `GameObject` address (0 is the null reference).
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

    /// The object's [`Transform`].
    pub fn transform(&self, rt: &Runtime) -> Result<Transform> {
        Ok(Transform(GET_TRANSFORM.call1(rt, self.0 as u64)? as usize))
    }

    /// Activate or deactivate the object locally (`GameObject.SetActive`).
    pub fn set_active(&self, rt: &Runtime, active: bool) -> Result<()> {
        SET_ACTIVE.call2(rt, self.0 as u64, active as u64)?;
        Ok(())
    }

    /// Whether the object is locally active (`GameObject.activeSelf`).
    pub fn active_self(&self, rt: &Runtime) -> Result<bool> {
        GET_ACTIVE_SELF.call_as::<bool>(rt, &[self.0 as u64])
    }
}
