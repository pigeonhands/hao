//! What a .NET runtime has to provide for [`Runtime`](crate::Runtime).
//!
//! [`Runtime`](crate::Runtime) holds one `dyn RuntimeBackend` and forwards to
//! it. An operation a runtime has no way to perform keeps the default body
//! here, which reports [`Error::UnsupportedOnBackend`].

use std::{ffi::c_void, path::Path};

use crate::caught_exception::{RawCaughtException, RawHandleCallOutcome};
use crate::error::{Error, Result};
use crate::handle_call::{
    HandleCallArgument, HandleCallArgumentKind, HandleCallResultKind, RawHandleCallResult,
};
use crate::invoke::InvokeArg;
use crate::Backend;

pub(crate) trait RuntimeBackend: Send + Sync {
    /// Which runtime this is.
    fn backend(&self) -> Backend;

    /// The error for an operation this runtime can't perform.
    fn unsupported(&self, operation: &'static str) -> Error {
        Error::UnsupportedOnBackend {
            backend: self.backend(),
            op: operation,
        }
    }

    /// Lets the calling thread run managed code.
    fn attach_thread(&self) {}

    /// Whether the calling thread can call managed methods in the state it is
    /// in.
    fn can_call_here(&self) -> bool {
        true
    }

    /// Whether [`in_managed_code`](Self::in_managed_code) keeps the collector
    /// from moving objects on the calling thread.
    fn can_hold_objects(&self) -> bool {
        true
    }

    /// Runs `managed_work`, a call of a method through its code pointer,
    /// with the calling thread in the state the runtime expects of a thread
    /// running managed code. Here: as it is.
    fn in_managed_code(&self, managed_work: &mut dyn FnMut()) {
        managed_work()
    }

    /// Calls `callback(context, 0)` with the calling thread in a GC-safe
    /// region: one the collector does not wait for.
    ///
    /// # Safety
    /// `callback` is sound to call with `context`.
    unsafe fn in_gc_safe_region(
        &self,
        _callback: unsafe extern "C" fn(*mut c_void, usize),
        _context: *mut c_void,
    ) -> Result<()> {
        Err(self.unsupported("in_gc_safe_region"))
    }

    fn load_assembly(&self, path: &Path) -> Result<()>;

    /// `name` is the assembly's name.
    fn load_assembly_bytes(&self, name: &str, bytes: &[u8]) -> Result<()>;

    fn function_pointer(
        &self,
        assembly: &str,
        type_name: &str,
        method: &str,
    ) -> Result<*const c_void>;

    fn method_pointer(
        &self,
        assembly: &str,
        type_name: &str,
        method: &str,
    ) -> Result<*const c_void>;

    /// As [`method_pointer`](Self::method_pointer), looking in whichever load
    /// context holds the assembly.
    fn method_pointer_from_loaded(
        &self,
        assembly: &str,
        type_name: &str,
        method: &str,
    ) -> Result<*const c_void> {
        self.method_pointer(assembly, type_name, method)
    }

    /// The core library method `namespace.type_name::method` with
    /// `param_count` parameters.
    #[cfg(feature = "hao")]
    fn corlib_method_pointer(
        &self,
        namespace: &str,
        type_name: &str,
        method: &str,
        param_count: i32,
    ) -> Result<*const c_void>;

    /// The overload of `type_name::method` with `param_count` parameters.
    fn find_method(
        &self,
        assembly: &str,
        type_name: &str,
        method: &str,
        param_count: i32,
    ) -> Result<*const c_void>;

    /// The overload of `type_name::method` with `param_count` parameters whose
    /// leading parameter types have the full names in `leading_parameter_types`.
    fn find_method_by_parameter_types(
        &self,
        assembly: &str,
        type_name: &str,
        method: &str,
        param_count: i32,
        leading_parameter_types: &[&str],
    ) -> Result<*const c_void>;

    /// The runtime's own handle for a method, for [`invoke_method`](Self::invoke_method).
    fn method_handle(
        &self,
        _assembly: &str,
        _type_name: &str,
        _method: &str,
        _param_count: i32,
        _leading_parameter_types: &[&str],
    ) -> Result<usize> {
        Err(self.unsupported("method_handle"))
    }

    /// The handle of `method` on `object`'s class or the nearest base
    /// declaring it.
    fn object_method(&self, _object: usize, _method: &str, _param_count: i32) -> Result<usize> {
        Err(self.unsupported("object_method"))
    }

    /// Calls `method` through the runtime's reflective invoke.
    fn invoke_method(
        &self,
        _method: usize,
        _this: usize,
        _args: &[InvokeArg<'_>],
    ) -> Result<usize> {
        Err(self.unsupported("invoke_method"))
    }

    /// As [`invoke_method`](Self::invoke_method), with what the method
    /// throws kept in a new GC handle.
    fn invoke_method_keeping_exception(
        &self,
        _method: usize,
        _this: usize,
        _args: &[InvokeArg<'_>],
    ) -> Result<std::result::Result<usize, RawCaughtException>> {
        Err(self.unsupported("invoke_method_keeping_exception"))
    }

    /// The address of a boxed value's data.
    fn unbox(&self, _boxed: usize) -> Result<usize> {
        Err(self.unsupported("unbox"))
    }

    /// Allocates a zeroed object without running a constructor.
    fn new_object(&self, _assembly: &str, _type_name: &str) -> Result<usize> {
        Err(self.unsupported("new_object"))
    }

    /// Allocates a `System.String`, returning its address.
    fn new_managed_string(&self, value: &str) -> Result<usize>;

    /// Asks for no collection during the next `budget` bytes of allocation.
    /// `false` when the runtime has no such region.
    fn suppress_gc(&self, _budget: i64) -> Result<bool> {
        Ok(false)
    }

    fn resume_gc(&self) -> Result<()> {
        Ok(())
    }

    /// A new handle to a new `System.String` holding `text`.
    fn new_string_handle(&self, _text: &str) -> Result<isize> {
        Err(self.unsupported("new_string_handle"))
    }

    fn warm_enumerate(&self) -> Result<()>;

    /// The addresses of the elements of the `IEnumerable` at `object`.
    fn enumerate(&self, object: usize) -> Result<Vec<usize>>;

    /// The .NET major version, where one applies.
    fn dotnet_major(&self) -> Option<u16> {
        None
    }

    fn type_names(&self, assembly: &str) -> Result<Vec<String>>;

    fn method_names(&self, assembly: &str, type_name: &str) -> Result<Vec<String>>;

    /// The byte offset of an instance field within its object.
    fn field_offset(&self, _assembly: &str, _type_name: &str, _field: &str) -> Result<usize> {
        Err(self.unsupported("field_offset"))
    }

    /// Calls the method at `method_pointer`, which returns an object, and
    /// returns a GC handle to the result, 0 for `null`.
    ///
    /// # Safety
    /// `method_pointer` is a managed method taking `arguments`.
    unsafe fn call_returning_handle(
        &self,
        _method_pointer: usize,
        _arguments: &[u64],
    ) -> Result<isize> {
        Err(self.unsupported("call_returning_handle"))
    }

    /// Calls the method at `method_pointer`, which returns a string, and
    /// returns a copy of the result.
    ///
    /// # Safety
    /// `method_pointer` is a managed method taking `arguments`.
    unsafe fn call_returning_string(
        &self,
        _method_pointer: usize,
        _arguments: &[u64],
    ) -> Result<Option<String>> {
        Err(self.unsupported("call_returning_string"))
    }

    /// Calls the method at `method_pointer` with the object behind the GC
    /// handle `receiver`, then `arguments`.
    ///
    /// # Safety
    /// `method_pointer` is a managed method taking those, and `receiver` is 0
    /// or a live handle.
    unsafe fn call_on_handle(
        &self,
        _method_pointer: usize,
        _receiver: isize,
        _arguments: &[u64],
    ) -> Result<u64> {
        Err(self.unsupported("call_on_handle"))
    }

    /// As [`call_on_handle`](Self::call_on_handle), for a method returning an
    /// object: returns a GC handle to the result, 0 for `null`.
    ///
    /// # Safety
    /// As for [`call_on_handle`](Self::call_on_handle).
    unsafe fn call_on_handle_returning_handle(
        &self,
        _method_pointer: usize,
        _receiver: isize,
        _arguments: &[u64],
    ) -> Result<isize> {
        Err(self.unsupported("call_on_handle_returning_handle"))
    }

    /// As [`call_on_handle`](Self::call_on_handle), for a method returning a
    /// string: returns a copy of the result.
    ///
    /// # Safety
    /// As for [`call_on_handle`](Self::call_on_handle).
    unsafe fn call_on_handle_returning_string(
        &self,
        _method_pointer: usize,
        _receiver: isize,
        _arguments: &[u64],
    ) -> Result<Option<String>> {
        Err(self.unsupported("call_on_handle_returning_string"))
    }

    /// Calls the method at `method_pointer` with `arguments`, each handle
    /// replaced by its object where the collector cannot move it, and returns
    /// the result read as `result_kind`.
    ///
    /// # Safety
    /// `method_pointer` is a managed method taking those arguments and
    /// returning that kind of result.
    unsafe fn call_with_handles(
        &self,
        _method_pointer: usize,
        _arguments: &[HandleCallArgument<'_>],
        _result_kind: HandleCallResultKind,
    ) -> Result<RawHandleCallResult> {
        Err(self.unsupported("call_with_handles"))
    }

    /// As [`call_with_handles`](Self::call_with_handles), catching a managed
    /// exception and rooting it in a new GC handle.
    ///
    /// # Safety
    /// As for [`call_with_handles`](Self::call_with_handles).
    unsafe fn call_with_handles_keeping_exception(
        &self,
        _method_pointer: usize,
        _arguments: &[HandleCallArgument<'_>],
        _result_kind: HandleCallResultKind,
    ) -> Result<RawHandleCallOutcome> {
        Err(self.unsupported("call_with_handles_keeping_exception"))
    }

    /// The entry point of the managed method that frees a GC handle to an
    /// exception and throws the exception again.
    fn rethrow_entry(&self) -> Result<usize> {
        Err(self.unsupported("rethrow_entry"))
    }

    /// Makes whatever a cooperative-mode thread needs ready for
    /// [`call_with_handles`](Self::call_with_handles) calls of this shape.
    fn warm_handle_call(
        &self,
        _argument_kinds: &[HandleCallArgumentKind],
        _result_kind: HandleCallResultKind,
    ) -> Result<()> {
        Ok(())
    }

    /// Frees a GC handle [`call_returning_handle`](Self::call_returning_handle)
    /// returned.
    fn free_object_handle(&self, _handle: isize) -> Result<()> {
        Err(self.unsupported("free_object_handle"))
    }

    /// A new GC handle to the object at `object_address`, which is not 0.
    ///
    /// # Safety
    /// `object_address` is a managed object that the collector cannot move or
    /// free before this call has rooted it.
    unsafe fn object_handle_from_address(&self, _object_address: usize) -> Result<isize> {
        Err(self.unsupported("object_handle_from_address"))
    }

    /// The address of the object behind the live GC handle `handle`.
    fn object_handle_target_address(&self, _handle: isize) -> Result<usize> {
        Err(self.unsupported("object_handle_target_address"))
    }

    /// A second GC handle to the object behind the live GC handle `handle`.
    fn clone_object_handle(&self, _handle: isize) -> Result<isize> {
        Err(self.unsupported("clone_object_handle"))
    }

    /// A new GC handle to what the reference field at `field_offset` of the
    /// object behind the live GC handle `handle` holds, 0 for `null`.
    ///
    /// # Safety
    /// `field_offset` is a reference-typed field of that object.
    unsafe fn read_object_field(&self, _handle: isize, _field_offset: usize) -> Result<isize> {
        Err(self.unsupported("read_object_field"))
    }

    /// Stores the object behind the GC handle `value` (`null` for 0) in the
    /// reference field at `field_offset` of the object behind the live GC
    /// handle `handle`, through the collector's write barrier.
    ///
    /// # Safety
    /// `field_offset` is a reference-typed field of that object, of a type
    /// the value can be stored in.
    unsafe fn write_object_field(
        &self,
        _handle: isize,
        _field_offset: usize,
        _value: isize,
    ) -> Result<()> {
        Err(self.unsupported("write_object_field"))
    }

    /// A new GC handle (0 for `null`) to each of the first `limit` elements
    /// of the `IEnumerable` behind the live GC handle `handle`.
    fn enumerate_object_handles(&self, _handle: isize, _limit: usize) -> Result<Vec<isize>> {
        Err(self.unsupported("enumerate_objects"))
    }

    /// Whether two GC handles, each live or 0, have the same target.
    fn is_same_object(&self, _first: isize, _second: isize) -> Result<bool> {
        Err(self.unsupported("is_same_object"))
    }

    /// A pinning GC handle to the object behind the live GC handle `handle`,
    /// and the object's address, which holds until that handle is freed.
    fn pin_object(&self, _handle: isize) -> Result<(isize, usize)> {
        Err(self.unsupported("pin"))
    }

    /// Calls `callback(context, address)` while the object behind the live
    /// GC handle `handle` is held in place at `address`. Here: under a
    /// pinning handle made for the call.
    ///
    /// # Safety
    /// `callback` is sound to call with `context`.
    unsafe fn with_pinned_object(
        &self,
        handle: isize,
        callback: unsafe extern "C" fn(*mut c_void, usize),
        context: *mut c_void,
    ) -> Result<()> {
        let (pinning, address) = self.pin_object(handle)?;
        unsafe { callback(context, address) };
        self.free_object_handle(pinning)
    }

    /// How many assemblies the runtime has loaded since this backend began
    /// counting, when it can count them. While the number stands, a lookup
    /// that found nothing would find nothing again.
    fn assemblies_loaded(&self) -> Option<u64> {
        None
    }

    /// The method `name` as a call through the runtime's invoke needs it, or
    /// why it can't be called that way.
    #[cfg(feature = "mono")]
    fn invoked_method(
        &self,
        _name: &crate::ManagedMethodName,
    ) -> Result<std::sync::Arc<crate::invoked_method::InvokedMethod>> {
        Err(self.unsupported("invoked_method"))
    }

    /// The method with compiled code at `code`: how its arguments and result
    /// are passed, as far as [`crate::native_signature`] needs it.
    #[cfg(any(feature = "coreclr", feature = "mono"))]
    fn describe_method_of_code(
        &self,
        _code: usize,
    ) -> Result<crate::native_signature::DescribedMethod> {
        Err(self.unsupported("native_signature"))
    }

    /// The layout of the struct that [`describe_method_of_code`] or this
    /// function named.
    ///
    /// [`describe_method_of_code`]: Self::describe_method_of_code
    #[cfg(any(feature = "coreclr", feature = "mono"))]
    fn describe_struct(
        &self,
        _structure: crate::native_signature::StructHandle,
    ) -> Result<crate::native_signature::DescribedStruct> {
        Err(self.unsupported("native_signature"))
    }

    /// This backend as CoreCLR, whose invoke helpers and hooks have no
    /// counterpart elsewhere.
    #[cfg(feature = "coreclr")]
    fn as_coreclr(&self) -> Option<&crate::coreclr::CoreClr> {
        None
    }
}
