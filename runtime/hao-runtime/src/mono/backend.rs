//! The Mono backend as a [`RuntimeBackend`](crate::backend::RuntimeBackend).

use std::{ffi::c_void, path::Path, sync::atomic::Ordering};

use super::{Mono, Ptr};
use crate::error::{Error, Result};
use crate::invoke::InvokeArg;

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

    fn load_assembly(&self, path: &Path) -> Result<()> {
        Mono::load_assembly(self, path)
    }

    fn load_assembly_bytes(&self, name: &str, bytes: &[u8]) -> Result<()> {
        Mono::load_assembly_bytes(self, name, bytes)
    }

    fn function_pointer(
        &self,
        assembly: &str,
        type_name: &str,
        method: &str,
    ) -> Result<*const c_void> {
        Mono::function_pointer(self, assembly, type_name, method)
    }

    fn method_pointer(
        &self,
        assembly: &str,
        type_name: &str,
        method: &str,
    ) -> Result<*const c_void> {
        Mono::method_pointer(self, assembly, type_name, method)
    }

    #[cfg(feature = "hao")]
    fn corlib_method_pointer(
        &self,
        namespace: &str,
        type_name: &str,
        method: &str,
        param_count: i32,
    ) -> Result<*const c_void> {
        Mono::corlib_method_pointer(self, namespace, type_name, method, param_count)
    }

    fn find_method(
        &self,
        assembly: &str,
        type_name: &str,
        method: &str,
        param_count: i32,
    ) -> Result<*const c_void> {
        Mono::find_method(self, assembly, type_name, method, param_count)
    }

    fn find_method_by_parameter_types(
        &self,
        assembly: &str,
        type_name: &str,
        method: &str,
        param_count: i32,
        leading_parameter_types: &[&str],
    ) -> Result<*const c_void> {
        self.find_method_typed(
            assembly,
            type_name,
            method,
            param_count,
            leading_parameter_types,
        )
    }

    fn method_handle(
        &self,
        assembly: &str,
        type_name: &str,
        method: &str,
        param_count: i32,
        leading_parameter_types: &[&str],
    ) -> Result<usize> {
        Mono::method_handle(
            self,
            assembly,
            type_name,
            method,
            param_count,
            leading_parameter_types,
        )
    }

    fn object_method(&self, object: usize, method: &str, param_count: i32) -> Result<usize> {
        Mono::object_method(self, object, method, param_count)
    }

    fn invoke_method(&self, method: usize, this: usize, args: &[InvokeArg<'_>]) -> Result<usize> {
        self.invoke(method, this, args)
    }

    fn unbox(&self, boxed: usize) -> Result<usize> {
        Mono::unbox(self, boxed)
    }

    fn new_object(&self, assembly: &str, type_name: &str) -> Result<usize> {
        Mono::new_object(self, assembly, type_name)
    }

    fn warm_enumerate(&self) -> Result<()> {
        Mono::warm_enumerate(self)
    }

    fn enumerate(&self, object: usize) -> Result<Vec<usize>> {
        Mono::enumerate(self, object)
    }

    fn type_names(&self, assembly: &str) -> Result<Vec<String>> {
        Mono::type_names(self, assembly)
    }

    fn method_names(&self, assembly: &str, type_name: &str) -> Result<Vec<String>> {
        Mono::method_names(self, assembly, type_name)
    }

    fn field_offset(&self, assembly: &str, type_name: &str, field: &str) -> Result<usize> {
        Mono::field_offset(self, assembly, type_name, field)
    }

    fn new_managed_string(&self, value: &str) -> Result<usize> {
        self.attach_thread();
        let utf16: Vec<u16> = value.encode_utf16().collect();
        let length = i32::try_from(utf16.len())
            .map_err(|_| Error::Other("the string is too long for a System.String".into()))?;
        let string = unsafe { (self.api.string_new_utf16)(self.domain, utf16.as_ptr(), length) };
        if string.is_null() {
            return Err(Error::Other("mono_string_new_utf16 failed".into()));
        }
        Ok(string as usize)
    }

    // The collector scans an attached thread's stack and registers
    // conservatively, so the address a direct call returns keeps its object
    // alive and in place until it is stored in a handle or copied.

    unsafe fn call_returning_handle(
        &self,
        method_pointer: usize,
        arguments: &[u64],
    ) -> Result<isize> {
        let object = unsafe { crate::jit::call_native(method_pointer, arguments) }? as Ptr;
        if object.is_null() {
            return Ok(0);
        }
        Ok(unsafe { (self.api.gchandle_new)(object, 0) } as isize)
    }

    unsafe fn call_returning_string(
        &self,
        method_pointer: usize,
        arguments: &[u64],
    ) -> Result<Option<String>> {
        let string = unsafe { crate::jit::call_native(method_pointer, arguments) }? as usize;
        if string == 0 {
            return Ok(None);
        }
        unsafe { crate::memory::read_managed_string(string, crate::Backend::Mono) }.map(Some)
    }

    unsafe fn call_on_handle(
        &self,
        method_pointer: usize,
        receiver: isize,
        arguments: &[u64],
    ) -> Result<u64> {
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
        Ok(unsafe { crate::jit::call_native(method_pointer, &slots) }?)
    }

    fn free_object_handle(&self, handle: isize) -> Result<()> {
        unsafe { (self.api.gchandle_free)(handle as u32) };
        Ok(())
    }
}
