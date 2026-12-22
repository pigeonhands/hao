//! Managed objects held from native code by a GC handle.
//!
//! A managed method's object result comes back to native code as an address.
//! On a thread outside managed code nothing keeps that address valid: the
//! collector can move or free the object before the address is used. The
//! calls here hand the result over in a form that stays valid instead:
//!
//! - [`Runtime::call_returning_handle`] roots the returned object in a GC
//!   handle before the thread leaves managed code, and returns an
//!   [`ObjectHandle`] that frees it when dropped;
//! - [`Runtime::call_on_handle`] calls a method with the handle's object as
//!   its first argument (the instance, for an instance method), reading the
//!   object out of the handle inside managed code;
//! - [`Runtime::call_returning_string`] copies a returned string out before
//!   the thread leaves managed code;
//! - [`Runtime::call_on_handle_returning_handle`] and
//!   [`Runtime::call_on_handle_returning_string`] do both: the receiver is
//!   read out of a handle and the result is rooted or copied.
//!
//! ```no_run
//! use hao_runtime::Runtime;
//! fn f(runtime: &Runtime) -> hao_runtime::Result<()> {
//!     // `static Node Game.Scene::Root()` and `string Game.Node::get_Name()`.
//!     let root = runtime.method_pointer("Game", "Game.Scene", "Root")? as usize;
//!     let get_name = runtime.method_pointer("Game", "Game.Node", "get_Name")? as usize;
//!
//!     // SAFETY: the pointers are those methods, called with their arguments.
//!     let node = unsafe { runtime.call_returning_handle(root, &[]) }?;
//!     if !node.is_null() {
//!         let name_length = unsafe { runtime.call_on_handle(get_name, &node, &[]) }?;
//!         println!("{name_length}");
//!     }
//!     Ok(())
//! }
//! ```
//!
//! On CoreCLR a thread in cooperative mode (see [`gc_mode`](crate::gc_mode))
//! can make these calls once [`Runtime::warm_try_call`] has run.

use crate::{Result, Runtime};

/// An owned GC handle to a managed object, or to nothing (`null`). The object
/// stays alive, and the handle keeps naming it wherever the collector moves
/// it, until the handle is dropped.
pub struct ObjectHandle {
    raw: isize,
    runtime: Runtime,
}

impl std::fmt::Debug for ObjectHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ObjectHandle({:#x})", self.raw)
    }
}

impl ObjectHandle {
    /// Takes ownership of a handle the runtime made: a `GCHandle` as
    /// `GCHandle.ToIntPtr` gives it on CoreCLR, a `mono_gchandle_new` id on
    /// Mono, or 0 for `null`.
    ///
    /// # Safety
    /// `raw` is 0 or a live handle of `runtime` that nothing else frees.
    pub unsafe fn from_raw(runtime: &Runtime, raw: isize) -> Self {
        Self {
            raw,
            runtime: runtime.clone(),
        }
    }

    /// The handle's value, as [`from_raw`](Self::from_raw) takes it. Managed
    /// code turns it back into the object with `GCHandle.FromIntPtr`.
    pub fn as_raw(&self) -> isize {
        self.raw
    }

    /// Gives up ownership without freeing the handle: the object stays alive
    /// until the returned value is freed some other way.
    pub fn into_raw(self) -> isize {
        let raw = self.raw;
        std::mem::forget(self);
        raw
    }

    /// Whether the handle is for `null` rather than an object.
    pub fn is_null(&self) -> bool {
        self.raw == 0
    }
}

impl Drop for ObjectHandle {
    fn drop(&mut self) {
        if self.raw == 0 {
            return;
        }
        if let Err(error) = self.runtime.0.free_object_handle(self.raw) {
            tracing::warn!("leaking managed object handle {:#x}: {error}", self.raw);
        }
    }
}

impl Runtime {
    /// Calls the managed method at `method_pointer`, which returns an object,
    /// with up to six integer or pointer `arguments`, and returns a GC handle
    /// to the result (see the [module docs](crate::object_handle)). A `null`
    /// result gives a handle for which [`ObjectHandle::is_null`] holds.
    ///
    /// A managed exception is [`Error::Managed`](crate::Error::Managed) on
    /// CoreCLR; Mono calls the method directly.
    ///
    /// # Safety
    /// As for [`invoke`](Self::invoke), for a method returning an object
    /// reference.
    pub unsafe fn call_returning_handle(
        &self,
        method_pointer: usize,
        arguments: &[u64],
    ) -> Result<ObjectHandle> {
        self.attach_thread();
        let raw = unsafe { self.0.call_returning_handle(method_pointer, arguments) }?;
        Ok(ObjectHandle {
            raw,
            runtime: self.clone(),
        })
    }

    /// Calls the managed method at `method_pointer`, which returns a
    /// `System.String`, with up to six integer or pointer `arguments`, and
    /// returns a copy of the string made before the thread left managed code;
    /// `None` for `null`.
    ///
    /// ```no_run
    /// use hao_runtime::Runtime;
    /// fn f(runtime: &Runtime, node: u64) -> hao_runtime::Result<()> {
    ///     let to_string = runtime.method_pointer("Game", "Game.Node", "Describe")? as usize;
    ///     // SAFETY: `Describe` is an instance method of the object at `node`.
    ///     let text: Option<String> = unsafe { runtime.call_returning_string(to_string, &[node]) }?;
    ///     let _ = text;
    ///     Ok(())
    /// }
    /// ```
    ///
    /// # Safety
    /// As for [`invoke`](Self::invoke), for a method returning a string.
    pub unsafe fn call_returning_string(
        &self,
        method_pointer: usize,
        arguments: &[u64],
    ) -> Result<Option<String>> {
        self.attach_thread();
        unsafe { self.0.call_returning_string(method_pointer, arguments) }
    }

    /// Calls the managed method at `method_pointer` with the object behind
    /// `receiver` as its first argument (the instance, for an instance
    /// method), followed by up to five integer or pointer `arguments`, and
    /// returns the raw integer return register. A handle for `null` passes
    /// `null`.
    ///
    /// # Safety
    /// As for [`invoke`](Self::invoke): the method takes the handle's object
    /// first, then `arguments`.
    pub unsafe fn call_on_handle(
        &self,
        method_pointer: usize,
        receiver: &ObjectHandle,
        arguments: &[u64],
    ) -> Result<u64> {
        self.attach_thread();
        unsafe {
            self.0
                .call_on_handle(method_pointer, receiver.raw, arguments)
        }
    }

    /// As [`call_on_handle`](Self::call_on_handle), for a method returning an
    /// object: the result comes back as a GC handle, as from
    /// [`call_returning_handle`](Self::call_returning_handle). With the two, a
    /// chain of calls from object to object holds no bare address.
    ///
    /// ```no_run
    /// use hao_runtime::{ObjectHandle, Result, Runtime};
    ///
    /// fn parent_of(runtime: &Runtime, node: &ObjectHandle) -> Result<ObjectHandle> {
    ///     // `Node Game.Node::GetParent()`.
    ///     let get_parent = runtime.method_pointer("Game", "Game.Node", "GetParent")? as usize;
    ///     // SAFETY: `GetParent` is an instance method of the node and takes nothing.
    ///     unsafe { runtime.call_on_handle_returning_handle(get_parent, node, &[]) }
    /// }
    /// ```
    ///
    /// # Safety
    /// As for [`call_on_handle`](Self::call_on_handle), for a method returning
    /// an object reference.
    pub unsafe fn call_on_handle_returning_handle(
        &self,
        method_pointer: usize,
        receiver: &ObjectHandle,
        arguments: &[u64],
    ) -> Result<ObjectHandle> {
        self.attach_thread();
        let raw = unsafe {
            self.0
                .call_on_handle_returning_handle(method_pointer, receiver.raw, arguments)
        }?;
        Ok(ObjectHandle {
            raw,
            runtime: self.clone(),
        })
    }

    /// As [`call_on_handle`](Self::call_on_handle), for a method returning a
    /// `System.String`: the result is a copy made before the thread left
    /// managed code, as from
    /// [`call_returning_string`](Self::call_returning_string); `None` for
    /// `null`.
    ///
    /// ```no_run
    /// use hao_runtime::{ObjectHandle, Result, Runtime};
    ///
    /// fn description(runtime: &Runtime, node: &ObjectHandle) -> Result<Option<String>> {
    ///     // `string Game.Node::Describe()`.
    ///     let describe = runtime.method_pointer("Game", "Game.Node", "Describe")? as usize;
    ///     // SAFETY: `Describe` is an instance method of the node and takes nothing.
    ///     unsafe { runtime.call_on_handle_returning_string(describe, node, &[]) }
    /// }
    /// ```
    ///
    /// # Safety
    /// As for [`call_on_handle`](Self::call_on_handle), for a method returning
    /// a string.
    pub unsafe fn call_on_handle_returning_string(
        &self,
        method_pointer: usize,
        receiver: &ObjectHandle,
        arguments: &[u64],
    ) -> Result<Option<String>> {
        self.attach_thread();
        unsafe {
            self.0
                .call_on_handle_returning_string(method_pointer, receiver.raw, arguments)
        }
    }
}
