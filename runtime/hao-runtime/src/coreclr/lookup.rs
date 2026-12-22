//! Method lookups through the loader's reflection helpers, cached by name.
//!
//! A lookup that finds nothing is remembered until the runtime loads another
//! assembly. A type added later to an assembly that is already loaded (a
//! dynamic assembly still being built) isn't noticed until then.

use std::ffi::c_void;

use super::{
    method_cache::{MethodLookup, MethodQuery},
    wide, CoreClr,
};
use crate::backend::RuntimeBackend;
use crate::error::{Error, Result};

/// The list of parameter types `FindMethodFromLoaded` compares against: each
/// type's full name followed by a newline, with C# aliases spelled out.
fn joined_type_names(parameter_types: &[&str]) -> String {
    parameter_types
        .iter()
        .flat_map(|name| [crate::type_names::full_name(name), "\n".into()])
        .collect()
}

impl CoreClr {
    /// A native-callable pointer to a static method, whether or not it is
    /// `[UnmanagedCallersOnly]`. The method is JIT-compiled first (so IL patched
    /// before the assembly was loaded takes effect), and the pointer uses the
    /// managed calling convention, which matches the C ABI for static methods
    /// with primitive and pointer arguments.
    pub fn method_pointer(
        &self,
        assembly: &str,
        type_name: &str,
        method: &str,
    ) -> Result<*const c_void> {
        let query = MethodQuery {
            lookup: MethodLookup::ByTypeName,
            assembly,
            type_name,
            method,
            leading_parameter_types: "",
        };
        self.cached_method(
            query,
            || {
                let full_name = wide(&format!("{}, {}", type_name, assembly));
                let name = wide(method);
                Ok(unsafe { (self.loader()?.get_method)(full_name.as_ptr(), name.as_ptr()) })
            },
            || {
                Error::NotFound(format!(
                    "method {}::{} (is it a unique static method?)",
                    type_name, method
                ))
            },
        )
    }

    /// Like [`method_pointer`](Self::method_pointer), but finds the type by
    /// iterating `AppDomain.CurrentDomain.GetAssemblies()` instead of
    /// `Type.GetType`. This resolves the type from whichever
    /// `AssemblyLoadContext` actually loaded the assembly (e.g. a game host's
    /// ALC), rather than the default ALC where the helper assembly lives.
    pub fn method_pointer_from_loaded(
        &self,
        assembly: &str,
        type_name: &str,
        method: &str,
    ) -> Result<*const c_void> {
        let query = MethodQuery {
            lookup: MethodLookup::FromLoaded,
            assembly,
            type_name,
            method,
            leading_parameter_types: "",
        };
        self.cached_method(
            query,
            || {
                let type_name_w = wide(type_name);
                let method_w = wide(method);
                let asm_w = wide(assembly);
                Ok(unsafe {
                    (self.loader()?.get_method_from_loaded)(
                        type_name_w.as_ptr(),
                        method_w.as_ptr(),
                        asm_w.as_ptr(),
                    )
                })
            },
            || {
                Error::NotFound(format!(
                    "method {}::{} in loaded assembly \"{}\"",
                    type_name, method, assembly
                ))
            },
        )
    }

    /// Like [`method_pointer_from_loaded`](Self::method_pointer_from_loaded)
    /// but matches by parameter count, so it works with overloaded methods.
    /// Generic method definitions are skipped. `leading_parameter_types`, type
    /// full names such as `"System.String"` or C# aliases such as `string`,
    /// also requires the first parameters to have those types.
    pub fn find_method_from_loaded(
        &self,
        assembly: &str,
        type_name: &str,
        method: &str,
        param_count: i32,
        leading_parameter_types: &[&str],
    ) -> Result<*const c_void> {
        let leading = joined_type_names(leading_parameter_types);
        let query = MethodQuery {
            lookup: MethodLookup::ByArity { param_count },
            assembly,
            type_name,
            method,
            leading_parameter_types: &leading,
        };
        self.cached_method(
            query,
            || {
                let type_name_w = wide(type_name);
                let method_w = wide(method);
                let asm_w = wide(assembly);
                let leading_w = (!leading.is_empty()).then(|| wide(&leading));
                Ok(unsafe {
                    (self.loader()?.find_method_from_loaded)(
                        type_name_w.as_ptr(),
                        method_w.as_ptr(),
                        asm_w.as_ptr(),
                        param_count,
                        leading_w.as_ref().map_or(std::ptr::null(), |w| w.as_ptr()),
                    )
                })
            },
            || {
                Error::NotFound(format!(
                    "method {}::{}({} params; {}) in loaded assembly \"{}\"",
                    type_name,
                    method,
                    param_count,
                    leading_parameter_types.join(", "),
                    assembly
                ))
            },
        )
    }

    /// The entry point `query` names, from the cache or from `lookup` (null
    /// for a method that isn't there, which `missing` describes).
    pub(super) fn cached_method(
        &self,
        query: MethodQuery<'_>,
        lookup: impl FnOnce() -> Result<*const c_void>,
        missing: impl FnOnce() -> Error,
    ) -> Result<*const c_void> {
        let assemblies_loaded = || RuntimeBackend::assemblies_loaded(self);
        self.methods
            .get_or_lookup(query, assemblies_loaded, lookup, missing)
    }
}
