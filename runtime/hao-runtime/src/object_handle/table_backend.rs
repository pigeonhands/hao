//! A backend for tests of what needs handles and no managed code.

use std::{
    collections::HashMap,
    ffi::c_void,
    path::Path,
    sync::{Arc, Mutex},
};

use crate::{backend::RuntimeBackend, Backend, Error, Result, Runtime};

/// A backend that keeps handles in a table and runs no managed code.
/// `supports_handles` off leaves the handle operations at their defaults.
#[derive(Default)]
pub(crate) struct TableBackend {
    supports_handles: bool,
    /// Live handles and the object address each one names.
    handles: Mutex<HashMap<isize, usize>>,
    next_handle: Mutex<isize>,
}

impl TableBackend {
    pub(crate) fn new_handle(&self, object_address: usize) -> isize {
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

pub(crate) fn table_runtime(supports_handles: bool) -> (Runtime, Arc<TableBackend>) {
    let backend = Arc::new(TableBackend {
        supports_handles,
        ..TableBackend::default()
    });
    (Runtime(backend.clone()), backend)
}

pub(crate) fn live_handles(backend: &TableBackend) -> usize {
    backend.handles.lock().unwrap().len()
}
