//! `UnityEngine.Object` — the base class of every Unity object.

use hao_runtime::{InvokeArg, Result, Runtime};

use super::UnityType;

hao_runtime::bindings! {
    GET_NAME: UnityType::Object, "get_name" 0;
    DESTROY:  UnityType::Object, "Destroy"  1;
}

/// A managed `UnityEngine.Object`, held by object address. Named `UnityObject`
/// to avoid colliding with the ubiquitous `Object`.
#[repr(transparent)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnityObject(pub(crate) usize);

impl UnityObject {
    /// Wrap a managed object address (0 is the null reference).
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

    /// The object's `name`, or `None` if the managed string is null. The
    /// text is copied out as the call returns, before anything else can run
    /// on the thread.
    pub fn name(&self, rt: &Runtime) -> Result<Option<String>> {
        let get_name = GET_NAME.resolve(rt)?;
        // SAFETY: `string Object.get_name()`, called on this object.
        unsafe { rt.call_returning_string(get_name, &[self.0 as u64]) }
    }

    /// Destroys the object at the end of the frame (`Object.Destroy`). Native
    /// Unity objects you create (a scratch `Texture2D`) aren't freed by the
    /// GC, so destroy them when done. Main thread only.
    pub fn destroy(&self, rt: &Runtime) -> Result<()> {
        DESTROY.invoke(rt, 0, &[InvokeArg::Object(self.0)])?;
        Ok(())
    }
}
