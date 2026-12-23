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
//!   read out of a handle and the result is rooted or copied;
//! - [`Runtime::call_with_handles`] reads any number of arguments out of
//!   handles, wherever the method takes them, among integers and floats (see
//!   [`handle_call`](crate::handle_call)).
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
//! Code that already holds a bare address moves to a handle with
//! [`ObjectHandle::from_object_address`], at a point where the address is
//! still known to be good. [`ObjectHandle::target_address`] gives the
//! object's address back for the moment a raw call needs it, and
//! [`ObjectHandle::try_clone`] makes a second, independent handle to the same
//! object.
//!
//! ```no_run
//! use hao_runtime::{ObjectHandle, Result, Runtime};
//!
//! /// Keeps the object a raw detour was called with past the detour's return.
//! /// The detour's thread is in cooperative mode, so the collector cannot
//! /// have moved the object since the detour read `object_address`.
//! unsafe fn keep(runtime: &Runtime, object_address: usize) -> Result<ObjectHandle> {
//!     unsafe { ObjectHandle::from_object_address(runtime, object_address) }
//! }
//!
//! fn share(kept: &ObjectHandle) -> Result<ObjectHandle> {
//!     kept.try_clone()
//! }
//! ```
//!
//! What a raw address would be read for has a counterpart that never holds
//! one (see [`contents`]): [`ObjectHandle::read_object_field`] and
//! [`ObjectHandle::write_object_field`] for a reference field,
//! [`ObjectHandle::enumerate_objects`] for the elements of a collection and
//! [`ObjectHandle::is_same_object`] for identity.
//!
//! Where native code does need an address, [`ObjectHandle::pin`] and
//! [`ObjectHandle::with_pinned_address`] hold the object in place for as long
//! as it is used (see [`pinned`]).
//!
//! On CoreCLR a thread in cooperative mode (see [`gc_mode`](crate::gc_mode))
//! can make these calls once [`Runtime::warm_try_call`] has run.

use crate::{Result, Runtime};

pub mod contents;
pub mod pinned;

pub use pinned::PinnedObjectHandle;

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

    /// Makes a strong (not pinning) GC handle to the object at
    /// `object_address`. Address 0 gives the handle for `null`.
    ///
    /// On CoreCLR the handle is a `GCHandle.Alloc` made inside managed code,
    /// on Mono a `mono_gchandle_new`. A failure to make it (CoreCLR: an
    /// exception such as `OutOfMemoryException`, or a cooperative-mode thread
    /// calling before [`Runtime::warm_try_call`] has run) is an error.
    ///
    /// ```no_run
    /// use hao_runtime::{ObjectHandle, Result, Runtime};
    ///
    /// fn keep_a_new_string(runtime: &Runtime) -> Result<ObjectHandle> {
    ///     // On CoreCLR no collection can start while the address is the only
    ///     // reference. Mono has no such region and needs none: its collector
    ///     // finds the address on this thread's stack.
    ///     let in_region = runtime.suppress_gc(1 << 20)?;
    ///     let text = runtime.new_managed_string("kept")?;
    ///     // SAFETY: nothing can have moved or freed the string yet.
    ///     let kept = unsafe { ObjectHandle::from_object_address(runtime, text.addr()) };
    ///     if in_region {
    ///         runtime.resume_gc()?;
    ///     }
    ///     kept
    /// }
    /// ```
    ///
    /// # Safety
    /// `object_address` is 0 or the address of a live managed object of
    /// `runtime` right now, and the collector cannot move or free that object
    /// between the moment the caller read the address and this call. That
    /// holds:
    ///
    /// - on CoreCLR, on a thread that has been in cooperative mode since it
    ///   read the address (a raw detour, see [`gc_mode`](crate::gc_mode)): no
    ///   collection runs until the thread reaches a safe point, and this call
    ///   roots the object at its first one. On a thread in preemptive mode a
    ///   collection can run at any instruction, so the address is good only
    ///   if something else holds the object in place: a pinning handle, a
    ///   `fixed` statement up the stack, or a no-collection region
    ///   ([`Runtime::suppress_gc`]) entered before the address was read;
    /// - on Mono, on a thread attached to the runtime
    ///   ([`Runtime::attach_thread`]) that has held the address in a local
    ///   variable or register since it got it from the runtime: the collector
    ///   scans an attached thread's stack and registers conservatively and
    ///   neither moves nor frees what they point at. An address read back
    ///   from native heap memory the collector does not scan has no such
    ///   guarantee.
    pub unsafe fn from_object_address(runtime: &Runtime, object_address: usize) -> Result<Self> {
        if object_address == 0 {
            return Ok(Self::null(runtime));
        }
        runtime.attach_thread();
        let raw = unsafe { runtime.0.object_handle_from_address(object_address) }?;
        Ok(Self {
            raw,
            runtime: runtime.clone(),
        })
    }

    /// The address of the handle's object right now, or 0 for `null`.
    ///
    /// The handle keeps the object alive but does not pin it: the address is
    /// only good while the caller keeps the collector from moving the object,
    /// under the conditions [`from_object_address`](Self::from_object_address)
    /// lists (CoreCLR: the calling thread is in cooperative mode and has not
    /// reached a safe point since, or the object is pinned, or a
    /// no-collection region is open; Mono: the thread is attached and keeps
    /// the address on its stack). Anywhere else, treat it as something to log
    /// at most, and prefer what reads the object out of the handle where the
    /// collector cannot move it: [`Runtime::call_on_handle`] and
    /// [`Runtime::call_with_handles`] for calls,
    /// [`read_object_field`](Self::read_object_field) for a field and
    /// [`is_same_object`](Self::is_same_object) for identity.
    pub fn target_address(&self) -> Result<usize> {
        if self.raw == 0 {
            return Ok(0);
        }
        self.runtime.attach_thread();
        self.runtime.0.object_handle_target_address(self.raw)
    }

    /// Makes a second handle to the same object, or another handle for
    /// `null`. The two are independent: dropping either leaves the other
    /// keeping the object alive.
    ///
    /// The object is read out of this handle and rooted again without its
    /// address leaving the runtime's sight, so this is safe on any thread.
    /// There is no `Clone` for the type, because making a handle can fail
    /// (see [`from_object_address`](Self::from_object_address)).
    pub fn try_clone(&self) -> Result<Self> {
        if self.raw == 0 {
            return Ok(Self::null(&self.runtime));
        }
        self.runtime.attach_thread();
        let raw = self.runtime.0.clone_object_handle(self.raw)?;
        Ok(Self {
            raw,
            runtime: self.runtime.clone(),
        })
    }

    /// The handle for `null`.
    fn null(runtime: &Runtime) -> Self {
        Self {
            raw: 0,
            runtime: runtime.clone(),
        }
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

#[cfg(test)]
mod tests {
    use std::{
        collections::HashMap,
        ffi::c_void,
        path::Path,
        sync::{Arc, Mutex},
    };

    use super::*;
    use crate::{backend::RuntimeBackend, Backend, Error};

    /// A backend that keeps handles in a table and runs no managed code.
    /// `supports_handles` off leaves the handle operations at their defaults.
    #[derive(Default)]
    struct TableBackend {
        supports_handles: bool,
        /// Live handles and the object address each one names.
        handles: Mutex<HashMap<isize, usize>>,
        next_handle: Mutex<isize>,
    }

    impl TableBackend {
        fn new_handle(&self, object_address: usize) -> isize {
            let mut next = self.next_handle.lock().unwrap();
            *next += 8;
            self.handles.lock().unwrap().insert(*next, object_address);
            *next
        }

        fn target(&self, handle: isize) -> Result<usize> {
            let handles = self.handles.lock().unwrap();
            let target = handles.get(&handle).copied();
            target.ok_or_else(|| Error::Other(format!("handle {handle:#x} is not live")))
        }
    }

    impl RuntimeBackend for TableBackend {
        fn backend(&self) -> Backend {
            Backend::Mono
        }

        fn load_assembly(&self, _path: &Path) -> Result<()> {
            Err(self.unsupported("load_assembly"))
        }

        fn load_assembly_bytes(&self, _name: &str, _bytes: &[u8]) -> Result<()> {
            Err(self.unsupported("load_assembly_bytes"))
        }

        fn function_pointer(
            &self,
            _assembly: &str,
            _type_name: &str,
            _method: &str,
        ) -> Result<*const c_void> {
            Err(self.unsupported("function_pointer"))
        }

        fn method_pointer(
            &self,
            _assembly: &str,
            _type_name: &str,
            _method: &str,
        ) -> Result<*const c_void> {
            Err(self.unsupported("method_pointer"))
        }

        #[cfg(feature = "hao")]
        fn corlib_method_pointer(
            &self,
            _namespace: &str,
            _type_name: &str,
            _method: &str,
            _param_count: i32,
        ) -> Result<*const c_void> {
            Err(self.unsupported("corlib_method_pointer"))
        }

        fn find_method(
            &self,
            _assembly: &str,
            _type_name: &str,
            _method: &str,
            _param_count: i32,
        ) -> Result<*const c_void> {
            Err(self.unsupported("find_method"))
        }

        fn find_method_by_parameter_types(
            &self,
            _assembly: &str,
            _type_name: &str,
            _method: &str,
            _param_count: i32,
            _leading_parameter_types: &[&str],
        ) -> Result<*const c_void> {
            Err(self.unsupported("find_method_by_parameter_types"))
        }

        fn new_managed_string(&self, _value: &str) -> Result<usize> {
            Err(self.unsupported("new_managed_string"))
        }

        fn warm_enumerate(&self) -> Result<()> {
            Err(self.unsupported("warm_enumerate"))
        }

        fn enumerate(&self, _object: usize) -> Result<Vec<usize>> {
            Err(self.unsupported("enumerate"))
        }

        fn type_names(&self, _assembly: &str) -> Result<Vec<String>> {
            Err(self.unsupported("type_names"))
        }

        fn method_names(&self, _assembly: &str, _type_name: &str) -> Result<Vec<String>> {
            Err(self.unsupported("method_names"))
        }

        fn free_object_handle(&self, handle: isize) -> Result<()> {
            let freed = self.handles.lock().unwrap().remove(&handle);
            freed
                .map(drop)
                .ok_or_else(|| Error::Other(format!("handle {handle:#x} is not live")))
        }

        unsafe fn object_handle_from_address(&self, object_address: usize) -> Result<isize> {
            if !self.supports_handles {
                return Err(self.unsupported("object_handle_from_address"));
            }
            assert_ne!(object_address, 0, "null never reaches the backend");
            Ok(self.new_handle(object_address))
        }

        fn object_handle_target_address(&self, handle: isize) -> Result<usize> {
            if !self.supports_handles {
                return Err(self.unsupported("object_handle_target_address"));
            }
            self.target(handle)
        }

        fn clone_object_handle(&self, handle: isize) -> Result<isize> {
            if !self.supports_handles {
                return Err(self.unsupported("clone_object_handle"));
            }
            Ok(self.new_handle(self.target(handle)?))
        }
    }

    fn table_runtime(supports_handles: bool) -> (Runtime, Arc<TableBackend>) {
        let backend = Arc::new(TableBackend {
            supports_handles,
            ..TableBackend::default()
        });
        (Runtime(backend.clone()), backend)
    }

    fn live_handles(backend: &TableBackend) -> usize {
        backend.handles.lock().unwrap().len()
    }

    #[test]
    fn address_zero_is_the_null_handle_and_asks_the_backend_nothing() {
        // The backend refuses every handle operation, so each `Ok` below was
        // answered without it.
        let (runtime, backend) = table_runtime(false);
        let nothing = unsafe { ObjectHandle::from_object_address(&runtime, 0) }.unwrap();
        assert!(nothing.is_null());
        assert_eq!(nothing.as_raw(), 0);
        assert_eq!(nothing.target_address().unwrap(), 0);
        let still_nothing = nothing.try_clone().unwrap();
        assert!(still_nothing.is_null());
        assert_eq!(still_nothing.target_address().unwrap(), 0);
        drop(nothing);
        drop(still_nothing);
        assert_eq!(live_handles(&backend), 0);
    }

    #[test]
    fn a_null_handle_from_raw_has_no_address_and_clones_to_null() {
        let (runtime, _backend) = table_runtime(false);
        let nothing = unsafe { ObjectHandle::from_raw(&runtime, 0) };
        assert_eq!(nothing.target_address().unwrap(), 0);
        assert!(nothing.try_clone().unwrap().is_null());
    }

    #[test]
    fn a_backend_without_handles_reports_which_operation_is_missing() {
        let (runtime, backend) = table_runtime(false);
        let unsupported = |result: Result<usize>, operation: &str| match result {
            Err(Error::UnsupportedOnBackend { op, .. }) => assert_eq!(op, operation),
            other => panic!("expected {operation} to be unsupported, got {other:?}"),
        };
        let made = unsafe { ObjectHandle::from_object_address(&runtime, 0x1000) };
        unsupported(made.map(|_| 0), "object_handle_from_address");
        // A handle made some other way still cannot be read or cloned.
        let raw = backend.new_handle(0x1000);
        let handle = unsafe { ObjectHandle::from_raw(&runtime, raw) };
        unsupported(handle.target_address(), "object_handle_target_address");
        unsupported(handle.try_clone().map(|_| 0), "clone_object_handle");
    }

    #[test]
    fn a_clone_is_a_second_handle_that_outlives_the_first() {
        let (runtime, backend) = table_runtime(true);
        let first = unsafe { ObjectHandle::from_object_address(&runtime, 0x2000) }.unwrap();
        assert!(!first.is_null());
        assert_eq!(first.target_address().unwrap(), 0x2000);
        let second = first.try_clone().unwrap();
        assert_ne!(second.as_raw(), first.as_raw());
        assert_eq!(live_handles(&backend), 2);
        drop(first);
        assert_eq!(live_handles(&backend), 1);
        assert_eq!(second.target_address().unwrap(), 0x2000);
        drop(second);
        assert_eq!(live_handles(&backend), 0);
    }
}
