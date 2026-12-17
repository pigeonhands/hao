//! `UnityEngine.Object` — the base class of every Unity object.

use hao_runtime::{memory, Result, Runtime};

use super::UnityType;

crate::bindings! {
    GET_NAME: UnityType::Object, "get_name" 0;
}

/// A managed `UnityEngine.Object`, held by object address. Named `UnityObject`
/// to avoid colliding with the ubiquitous `Object`.
#[repr(transparent)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnityObject(pub usize);

impl UnityObject {
    /// Wrap a managed object address (0 is the null reference).
    pub const fn from_addr(addr: usize) -> Self {
        Self(addr)
    }

    /// The object's `name`, or `None` if the managed string is null.
    ///
    /// Decodes the `System.String` with the backend-correct layout via
    /// [`memory::read_managed_string`] (so it works on Mono, unlike the
    /// CoreCLR-only [`Runtime::read_managed_string`]).
    pub fn name(&self, rt: &Runtime) -> Result<Option<String>> {
        let string = GET_NAME.call1(rt, self.0 as u64)? as usize;
        if string == 0 {
            return Ok(None);
        }
        Ok(Some(memory::read_managed_string(string, rt.backend())?))
    }
}
