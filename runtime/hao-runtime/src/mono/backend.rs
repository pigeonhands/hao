//! The Mono backend as a [`RuntimeBackend`](crate::backend::RuntimeBackend).

use std::{ffi::c_void, path::Path, sync::atomic::Ordering};

use super::{Mono, Ptr};
use crate::error::{Error, Result};
use crate::invoke::InvokeArg;

// Whatever enters the runtime does so GC-unsafe (`gc_region`), as managed
// code would: looking up a class, compiling a method or allocating can wait
// for one of the runtime's locks, and Mono aborts when the thread that waits
// is GC-safe.
impl crate::backend::RuntimeBackend for Mono {
    fn assemblies_loaded(&self) -> Option<u64> {
        self.assemblies_loaded
            .map(|counter| counter.load(Ordering::SeqCst))
    }

    fn backend(&self) -> crate::Backend {
        crate::Backend::Mono
    }

    fn attach_thread(&self) {
        Mono::attach_thread(self)
    }

    fn in_managed_code(&self, managed_work: &mut dyn FnMut()) {
        Mono::in_managed_code(self, managed_work)
    }

    unsafe fn in_gc_safe_region(
        &self,
        callback: unsafe extern "C" fn(*mut c_void, usize),
        context: *mut c_void,
    ) -> Result<()> {
        unsafe { Mono::in_gc_safe_region(self, callback, context) }
    }

    fn load_assembly(&self, path: &Path) -> Result<()> {
        self.in_managed_code(|| Mono::load_assembly(self, path))
    }

    fn load_assembly_bytes(&self, name: &str, bytes: &[u8]) -> Result<()> {
        self.in_managed_code(|| Mono::load_assembly_bytes(self, name, bytes))
    }

    fn describe_method_of_code(
        &self,
        code: usize,
    ) -> Result<crate::native_signature::DescribedMethod> {
        self.in_managed_code(|| Mono::describe_method_of_code(self, code))
    }

    fn describe_struct(
        &self,
        structure: crate::native_signature::StructHandle,
    ) -> Result<crate::native_signature::DescribedStruct> {
        self.in_managed_code(|| Mono::describe_struct(self, structure))
    }

    fn invoked_method(
        &self,
        name: &crate::ManagedMethodName,
    ) -> Result<std::sync::Arc<crate::invoked_method::InvokedMethod>> {
        Mono::invoked_method(self, name)
    }

    fn function_pointer(
        &self,
        assembly: &str,
        type_name: &str,
        method: &str,
    ) -> Result<*const c_void> {
        self.in_managed_code(|| Mono::function_pointer(self, assembly, type_name, method))
    }

    fn method_pointer(
        &self,
        assembly: &str,
        type_name: &str,
        method: &str,
    ) -> Result<*const c_void> {
        self.in_managed_code(|| Mono::method_pointer(self, assembly, type_name, method))
    }

    #[cfg(feature = "hao")]
    fn corlib_method_pointer(
        &self,
        namespace: &str,
        type_name: &str,
        method: &str,
        param_count: i32,
    ) -> Result<*const c_void> {
        self.in_managed_code(|| {
            Mono::corlib_method_pointer(self, namespace, type_name, method, param_count)
        })
    }

    fn find_method(
        &self,
        assembly: &str,
        type_name: &str,
        method: &str,
        param_count: i32,
    ) -> Result<*const c_void> {
        self.in_managed_code(|| Mono::find_method(self, assembly, type_name, method, param_count))
    }

    fn find_method_by_parameter_types(
        &self,
        assembly: &str,
        type_name: &str,
        method: &str,
        param_count: i32,
        leading_parameter_types: &[&str],
    ) -> Result<*const c_void> {
        self.in_managed_code(|| {
            self.find_method_typed(
                assembly,
                type_name,
                method,
                param_count,
                leading_parameter_types,
            )
        })
    }

    fn method_handle(
        &self,
        assembly: &str,
        type_name: &str,
        method: &str,
        param_count: i32,
        leading_parameter_types: &[&str],
    ) -> Result<usize> {
        self.in_managed_code(|| {
            Mono::method_handle(
                self,
                assembly,
                type_name,
                method,
                param_count,
                leading_parameter_types,
            )
        })
    }

    fn object_method(&self, object: usize, method: &str, param_count: i32) -> Result<usize> {
        self.in_managed_code(|| Mono::object_method(self, object, method, param_count))
    }

    fn invoke_method(&self, method: usize, this: usize, args: &[InvokeArg<'_>]) -> Result<usize> {
        self.in_managed_code(|| self.invoke(method, this, args))
    }

    fn invoke_method_keeping_exception(
        &self,
        method: usize,
        this: usize,
        args: &[InvokeArg<'_>],
    ) -> Result<std::result::Result<usize, crate::caught_exception::RawCaughtException>> {
        self.invoke_keeping_exception(method, this, args)
    }

    fn unbox(&self, boxed: usize) -> Result<usize> {
        self.in_managed_code(|| Mono::unbox(self, boxed))
    }

    fn new_object(&self, assembly: &str, type_name: &str) -> Result<usize> {
        self.in_managed_code(|| Mono::new_object(self, assembly, type_name))
    }

    fn warm_enumerate(&self) -> Result<()> {
        self.in_managed_code(|| Mono::warm_enumerate(self))
    }

    fn enumerate(&self, object: usize) -> Result<Vec<usize>> {
        self.in_managed_code(|| Mono::enumerate(self, object))
    }

    fn type_names(&self, assembly: &str) -> Result<Vec<String>> {
        self.in_managed_code(|| Mono::type_names(self, assembly))
    }

    fn method_names(&self, assembly: &str, type_name: &str) -> Result<Vec<String>> {
        self.in_managed_code(|| Mono::method_names(self, assembly, type_name))
    }

    fn field_offset(&self, assembly: &str, type_name: &str, field: &str) -> Result<usize> {
        self.in_managed_code(|| Mono::field_offset(self, assembly, type_name, field))
    }

    fn new_managed_string(&self, value: &str) -> Result<usize> {
        let utf16: Vec<u16> = value.encode_utf16().collect();
        let length = i32::try_from(utf16.len())
            .map_err(|_| Error::Other("the string is too long for a System.String".into()))?;
        let string = self.in_managed_code(|| unsafe {
            (self.api.string_new_utf16)(self.domain, utf16.as_ptr(), length)
        });
        if string.is_null() {
            return Err(Error::Other("mono_string_new_utf16 failed".into()));
        }
        Ok(string as usize)
    }

    fn new_string_handle(&self, text: &str) -> Result<isize> {
        // One stretch, so that nothing moves the string before it is rooted.
        self.in_managed_code(|| {
            let string = crate::backend::RuntimeBackend::new_managed_string(self, text)?;
            Ok(self.object_handle(string as u64))
        })
    }

    // Each direct call is one stretch of managed code (`gc_region`): the
    // thread is GC-unsafe from the reading of a handle's object, through the
    // call, to the storing of the result in a handle or its copying. In
    // that state the collector scans the thread's stack and registers
    // conservatively, so an address held there keeps its object alive and
    // in place.

    unsafe fn call_returning_handle(
        &self,
        method_pointer: usize,
        arguments: &[u64],
    ) -> Result<isize> {
        self.in_managed_code(|| {
            let object = unsafe { crate::jit::call_native(method_pointer, arguments) }?;
            Ok(self.object_handle(object))
        })
    }

    unsafe fn call_returning_string(
        &self,
        method_pointer: usize,
        arguments: &[u64],
    ) -> Result<Option<String>> {
        self.in_managed_code(|| {
            let string = unsafe { crate::jit::call_native(method_pointer, arguments) }?;
            unsafe { copy_string(string) }
        })
    }

    unsafe fn call_on_handle(
        &self,
        method_pointer: usize,
        receiver: isize,
        arguments: &[u64],
    ) -> Result<u64> {
        self.in_managed_code(|| {
            let slots = self.handle_target_then_arguments(receiver, arguments)?;
            Ok(unsafe { crate::jit::call_native(method_pointer, &slots) }?)
        })
    }

    unsafe fn call_on_handle_returning_handle(
        &self,
        method_pointer: usize,
        receiver: isize,
        arguments: &[u64],
    ) -> Result<isize> {
        self.in_managed_code(|| {
            let slots = self.handle_target_then_arguments(receiver, arguments)?;
            let object = unsafe { crate::jit::call_native(method_pointer, &slots) }?;
            Ok(self.object_handle(object))
        })
    }

    unsafe fn call_on_handle_returning_string(
        &self,
        method_pointer: usize,
        receiver: isize,
        arguments: &[u64],
    ) -> Result<Option<String>> {
        self.in_managed_code(|| {
            let slots = self.handle_target_then_arguments(receiver, arguments)?;
            let string = unsafe { crate::jit::call_native(method_pointer, &slots) }?;
            unsafe { copy_string(string) }
        })
    }

    unsafe fn call_with_handles(
        &self,
        method_pointer: usize,
        arguments: &[crate::handle_call::HandleCallArgument<'_>],
        result_kind: crate::handle_call::HandleCallResultKind,
    ) -> Result<crate::handle_call::RawHandleCallResult> {
        unsafe { Mono::call_with_handles(self, method_pointer, arguments, result_kind) }
    }

    unsafe fn call_with_handles_keeping_exception(
        &self,
        method_pointer: usize,
        arguments: &[crate::handle_call::HandleCallArgument<'_>],
        result_kind: crate::handle_call::HandleCallResultKind,
    ) -> Result<crate::caught_exception::RawHandleCallOutcome> {
        unsafe {
            Mono::call_with_handles_keeping_exception(self, method_pointer, arguments, result_kind)
        }
    }

    fn rethrow_entry(&self) -> Result<usize> {
        Mono::rethrow_entry(self)
    }

    fn warm_handle_call(
        &self,
        argument_kinds: &[crate::handle_call::HandleCallArgumentKind],
        result_kind: crate::handle_call::HandleCallResultKind,
    ) -> Result<()> {
        Mono::warm_handle_call(self, argument_kinds, result_kind)
    }

    unsafe fn read_object_field(&self, handle: isize, field_offset: usize) -> Result<isize> {
        self.in_managed_code(|| unsafe { Mono::read_object_field(self, handle, field_offset) })
    }

    unsafe fn write_object_field(
        &self,
        handle: isize,
        field_offset: usize,
        value: isize,
    ) -> Result<()> {
        self.in_managed_code(|| unsafe {
            Mono::write_object_field(self, handle, field_offset, value)
        })
    }

    fn enumerate_object_handles(&self, handle: isize, limit: usize) -> Result<Vec<isize>> {
        self.in_managed_code(|| Mono::enumerate_object_handles(self, handle, limit))
    }

    fn is_same_object(&self, first: isize, second: isize) -> Result<bool> {
        self.in_managed_code(|| Mono::is_same_object(self, first, second))
    }

    fn pin_object(&self, handle: isize) -> Result<(isize, usize)> {
        self.in_managed_code(|| Mono::pin_object(self, handle))
    }

    fn free_object_handle(&self, handle: isize) -> Result<()> {
        unsafe { (self.api.gchandle_free)(handle as u32) };
        Ok(())
    }

    unsafe fn object_handle_from_address(&self, object_address: usize) -> Result<isize> {
        Ok(self.in_managed_code(|| self.object_handle(object_address as u64)))
    }

    fn object_handle_target_address(&self, handle: isize) -> Result<usize> {
        let target =
            self.in_managed_code(|| unsafe { (self.api.gchandle_get_target)(handle as u32) });
        Ok(target as usize)
    }

    fn clone_object_handle(&self, handle: isize) -> Result<isize> {
        // The target's address stays on this thread's stack, which the
        // collector scans while the thread is GC-unsafe, until the new
        // handle roots it.
        self.in_managed_code(|| {
            let object = unsafe { (self.api.gchandle_get_target)(handle as u32) };
            Ok(self.object_handle(object as u64))
        })
    }
}

impl Mono {
    /// A new GC handle to the object a call returned, 0 for `null`.
    pub(super) fn object_handle(&self, object: u64) -> isize {
        if object == 0 {
            return 0;
        }
        (unsafe { (self.api.gchandle_new)(object as Ptr, 0) }) as isize
    }

    /// The argument slots of a call on the object behind the GC handle
    /// `receiver` (`null` for 0): that object, then up to five `arguments`.
    fn handle_target_then_arguments(&self, receiver: isize, arguments: &[u64]) -> Result<Vec<u64>> {
        if arguments.len() > 5 {
            return Err(Error::TooManyArguments {
                given: arguments.len(),
                max: 5,
            });
        }
        let object = match receiver {
            0 => std::ptr::null_mut(),
            handle => unsafe { (self.api.gchandle_get_target)(handle as u32) },
        };
        let mut slots = vec![object as u64];
        slots.extend_from_slice(arguments);
        Ok(slots)
    }
}

/// A copy of the `System.String` a call returned, `None` for `null`.
///
/// # Safety
/// `string` is 0 or the address of a live string.
pub(super) unsafe fn copy_string(string: u64) -> Result<Option<String>> {
    if string == 0 {
        return Ok(None);
    }
    unsafe { crate::memory::read_managed_string(string as usize, crate::Backend::Mono) }.map(Some)
}
