//! Method lookups through the loader's reflection helpers, cached by name.

use std::ffi::c_void;

use super::{wide, CoreClr};
use crate::error::{Error, Result};

/// Which loader helper resolved a method, part of a [`MethodKey`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum MethodLookup {
    /// `GetMethod`: `Type.GetType` by assembly-qualified name.
    ByTypeName,
    /// `GetMethodFromLoaded`: the type from the loaded assembly, method by name.
    FromLoaded,
    /// `FindMethodFromLoaded`: by name, parameter count and leading parameter
    /// types.
    ByArity { param_count: i32 },
}

/// A method lookup whose native entry point is cached in
/// [`CoreClr::methods`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct MethodKey {
    lookup: MethodLookup,
    assembly: String,
    type_name: String,
    method: String,
    /// The leading parameter types a `ByArity` lookup asks for, as
    /// [`joined_type_names`] spells them; empty for none.
    leading_parameter_types: String,
}

impl MethodKey {
    fn new(lookup: MethodLookup, assembly: &str, type_name: &str, method: &str) -> Self {
        Self {
            lookup,
            assembly: assembly.to_string(),
            type_name: type_name.to_string(),
            method: method.to_string(),
            leading_parameter_types: String::new(),
        }
    }
}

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
        let key = MethodKey::new(MethodLookup::ByTypeName, assembly, type_name, method);
        self.cached_method(key, || {
            let full_name = wide(&format!("{}, {}", type_name, assembly));
            let name = wide(method);
            let pointer = unsafe { (self.loader()?.get_method)(full_name.as_ptr(), name.as_ptr()) };
            if pointer.is_null() {
                return Err(Error::NotFound(format!(
                    "method {}::{} (is it a unique static method?)",
                    type_name, method
                )));
            }
            Ok(pointer)
        })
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
        let key = MethodKey::new(MethodLookup::FromLoaded, assembly, type_name, method);
        self.cached_method(key, || {
            let type_name_w = wide(type_name);
            let method_w = wide(method);
            let asm_w = wide(assembly);
            let pointer = unsafe {
                (self.loader()?.get_method_from_loaded)(
                    type_name_w.as_ptr(),
                    method_w.as_ptr(),
                    asm_w.as_ptr(),
                )
            };
            if pointer.is_null() {
                return Err(Error::NotFound(format!(
                    "method {}::{} in loaded assembly \"{}\"",
                    type_name, method, assembly
                )));
            }
            Ok(pointer)
        })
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
        let key = MethodKey {
            leading_parameter_types: leading.clone(),
            ..MethodKey::new(
                MethodLookup::ByArity { param_count },
                assembly,
                type_name,
                method,
            )
        };
        self.cached_method(key, || {
            let type_name_w = wide(type_name);
            let method_w = wide(method);
            let asm_w = wide(assembly);
            let leading_w = (!leading.is_empty()).then(|| wide(&leading));
            let pointer = unsafe {
                (self.loader()?.find_method_from_loaded)(
                    type_name_w.as_ptr(),
                    method_w.as_ptr(),
                    asm_w.as_ptr(),
                    param_count,
                    leading_w.as_ref().map_or(std::ptr::null(), |w| w.as_ptr()),
                )
            };
            if pointer.is_null() {
                return Err(Error::NotFound(format!(
                    "method {}::{}({} params; {}) in loaded assembly \"{}\"",
                    type_name,
                    method,
                    param_count,
                    leading_parameter_types.join(", "),
                    assembly
                )));
            }
            Ok(pointer)
        })
    }

    /// The entry point cached under `key`, or `lookup`'s result, cached when
    /// it succeeds. The lock isn't held during `lookup`, which runs managed
    /// code; two threads may both look up a new key, with the same result.
    fn cached_method(
        &self,
        key: MethodKey,
        lookup: impl FnOnce() -> Result<*const c_void>,
    ) -> Result<*const c_void> {
        let methods = || self.methods.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(&pointer) = methods().get(&key) {
            return Ok(pointer as *const c_void);
        }
        let pointer = lookup()?;
        methods().insert(key, pointer as usize);
        Ok(pointer)
    }
}
