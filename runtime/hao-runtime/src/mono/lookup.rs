//! Finding assemblies, classes and methods by name.

use std::ffi::{c_int, c_void};

use super::{cstr, Mono, Ptr, MONO_TABLE_TYPEDEF, MONO_TOKEN_TYPE_DEF};
use crate::error::{cstring, Error, Result};
use crate::type_names::same_type_name;

impl Mono {
    /// The `MonoImage*` of a loaded assembly. Checks the registration cache
    /// first, then falls back to `mono_image_loaded`, which finds an assembly
    /// the host process already loaded (e.g. a Unity game's `Assembly-CSharp`)
    /// without needing its path. A found image is cached for next time.
    pub(super) fn image(&self, assembly: &str) -> Result<Ptr> {
        if let Some(&image) = self
            .images
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(assembly)
        {
            return Ok(image as Ptr);
        }
        let c_name = cstring(assembly)?;
        let image = unsafe { (self.api.image_loaded)(c_name.as_ptr()) };
        if image.is_null() {
            return Err(Error::NotFound(format!("loaded assembly {}", assembly)));
        }
        self.images
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(assembly.to_owned(), image as usize);
        Ok(image as Ptr)
    }

    /// The byte offset of instance field `field` within objects of
    /// `type_name` (in a loaded `assembly`), via `mono_class_get_field_from_name`
    /// + `mono_field_get_offset`. Read/write the field at `object_address + offset`.
    pub fn field_offset(&self, assembly: &str, type_name: &str, field: &str) -> Result<usize> {
        self.attach_thread();
        let class = self.class(assembly, type_name)?;
        let field_c = cstring(field)?;
        unsafe {
            let field_ptr = (self.api.class_get_field_from_name)(class, field_c.as_ptr());
            if field_ptr.is_null() {
                return Err(Error::NotFound(format!("field {}::{}", type_name, field)));
            }
            Ok((self.api.field_get_offset)(field_ptr) as usize)
        }
    }

    /// Resolves `type_name::method` to a `MonoMethod*`, matching any arity.
    pub(super) fn resolve_method(
        &self,
        assembly: &str,
        type_name: &str,
        method: &str,
    ) -> Result<Ptr> {
        self.resolve_method_arity(assembly, type_name, method, -1)
    }

    /// Resolves `type_name::method` to a `MonoMethod*`, matching the overload
    /// with `params` parameters (`-1` matches any arity).
    pub(super) fn resolve_method_arity(
        &self,
        assembly: &str,
        type_name: &str,
        method: &str,
        params: c_int,
    ) -> Result<Ptr> {
        let class = self.class(assembly, type_name)?;
        let method_name = cstring(method)?;
        let method_ptr =
            unsafe { (self.api.class_get_method_from_name)(class, method_name.as_ptr(), params) };
        if method_ptr.is_null() {
            return Err(Error::NotFound(format!("method {}::{}", type_name, method)));
        }
        Ok(method_ptr)
    }

    /// The `MonoClass*` of `type_name` (`namespace.name`) in a loaded assembly.
    pub(super) fn class(&self, assembly: &str, type_name: &str) -> Result<Ptr> {
        self.attach_thread();
        let image = self.image(assembly)?;
        let (namespace, name) = type_name.rsplit_once('.').unwrap_or(("", type_name));
        let (namespace, name) = (cstring(namespace)?, cstring(name)?);
        let class = unsafe { (self.api.class_from_name)(image, namespace.as_ptr(), name.as_ptr()) };
        if class.is_null() {
            return Err(Error::NotFound(format!(
                "type {} in {}",
                type_name, assembly
            )));
        }
        Ok(class)
    }

    /// The full type names of a `MonoMethod*`'s parameters, in order, as
    /// `mono_type_get_name` spells them (e.g. `UnityEngine.Texture`,
    /// `System.Int32`).
    pub(super) fn param_type_names(&self, method: Ptr) -> Vec<String> {
        let mut out = Vec::new();
        unsafe {
            let sig = (self.api.method_signature)(method);
            if sig.is_null() {
                return out;
            }
            // `iter` must start null; Mono advances it and returns null when done.
            let mut iter: Ptr = std::ptr::null_mut();
            loop {
                let ty = (self.api.signature_get_params)(sig, &mut iter);
                if ty.is_null() {
                    break;
                }
                // mono_type_get_name allocates; the caller frees with mono_free.
                let name = (self.api.type_get_name)(ty);
                out.push(cstr(name));
                if !name.is_null() {
                    (self.api.free)(name.cast());
                }
            }
        }
        out
    }

    /// Resolves the overload of `type_name::method` that takes `param_count`
    /// parameters whose leading types are `leading` (full names such as
    /// `"UnityEngine.Texture"`; C# aliases like `int` are accepted). With
    /// `leading.len() == param_count` this is an exact signature match, which
    /// tells apart overloads that differ in any parameter, e.g.
    /// `Graphics.Blit(Texture, RenderTexture)` and `Blit(Texture, Material)`.
    pub(super) fn resolve_method_typed(
        &self,
        assembly: &str,
        type_name: &str,
        method: &str,
        param_count: c_int,
        leading: &[&str],
    ) -> Result<Ptr> {
        let class = self.class(assembly, type_name)?;
        let mut iter: Ptr = std::ptr::null_mut();
        loop {
            let candidate = unsafe { (self.api.class_get_methods)(class, &mut iter) };
            if candidate.is_null() {
                break;
            }
            if cstr(unsafe { (self.api.method_get_name)(candidate) }) != method {
                continue;
            }
            let sig = unsafe { (self.api.method_signature)(candidate) };
            if sig.is_null()
                || unsafe { (self.api.signature_get_param_count)(sig) } as c_int != param_count
            {
                continue;
            }
            if params_match(&self.param_type_names(candidate), leading) {
                return Ok(candidate);
            }
        }
        Err(Error::NotFound(format!(
            "method {}::{}({})",
            type_name,
            method,
            leading.join(", ")
        )))
    }

    /// The `MonoMethod*` of `type_name::method` with `param_count` parameters,
    /// whose leading parameter types are `leading` (empty matches by count
    /// alone). For [`invoke`](Self::invoke).
    pub fn method_handle(
        &self,
        assembly: &str,
        type_name: &str,
        method: &str,
        param_count: c_int,
        leading: &[&str],
    ) -> Result<usize> {
        let method_ptr = if leading.is_empty() {
            self.resolve_method_arity(assembly, type_name, method, param_count)?
        } else {
            self.resolve_method_typed(assembly, type_name, method, param_count, leading)?
        };
        Ok(method_ptr as usize)
    }

    /// The `MonoMethod*` named `method` with `param_count` parameters on
    /// `obj`'s runtime class, or the nearest base class that declares it. The
    /// runtime class is fully instantiated, so this reaches methods of generic
    /// types (`AssetOrDirectReference<Sprite>.WaitForCompletion`) that a lookup
    /// by type name can't name.
    pub fn object_method(&self, obj: usize, method: &str, param_count: c_int) -> Result<usize> {
        self.attach_thread();
        if obj == 0 {
            return Err(Error::Memory("object_method on null".into()));
        }
        let method_name = cstring(method)?;
        let mut class = unsafe { (self.api.object_get_class)(obj as Ptr) };
        while !class.is_null() {
            let found = unsafe {
                (self.api.class_get_method_from_name)(class, method_name.as_ptr(), param_count)
            };
            if !found.is_null() {
                return Ok(found as usize);
            }
            class = unsafe { (self.api.class_get_parent)(class) };
        }
        Err(Error::NotFound(format!(
            "method {}({} params) on the object's class",
            method, param_count
        )))
    }

    /// Like [`find_method`](Self::find_method), but picks the overload by
    /// parameter types too (see [`resolve_method_typed`](Self::resolve_method_typed)).
    pub fn find_method_typed(
        &self,
        assembly: &str,
        type_name: &str,
        method: &str,
        param_count: c_int,
        leading: &[&str],
    ) -> Result<*const c_void> {
        let method_ptr =
            self.resolve_method_typed(assembly, type_name, method, param_count, leading)?;
        let code = unsafe { (self.api.compile_method)(method_ptr) };
        if code.is_null() {
            return Err(Error::Other(format!(
                "could not compile {}::{}({})",
                type_name,
                method,
                leading.join(", ")
            )));
        }
        Ok(code)
    }

    pub fn function_pointer(
        &self,
        assembly: &str,
        type_name: &str,
        method: &str,
    ) -> Result<*const c_void> {
        let method_ptr = self.resolve_method(assembly, type_name, method)?;
        let thunk = unsafe { (self.api.method_get_unmanaged_thunk)(method_ptr) };
        if thunk.is_null() {
            return Err(Error::Other(format!(
                "no unmanaged thunk for {}::{}",
                type_name, method
            )));
        }
        Ok(thunk)
    }

    /// The method's JIT-compiled native code, callable with the managed calling
    /// convention and with no trailing exception argument. Mono can do this for
    /// any static method, so there is no `[UnmanagedCallersOnly]` requirement.
    pub fn method_pointer(
        &self,
        assembly: &str,
        type_name: &str,
        method: &str,
    ) -> Result<*const c_void> {
        let method_ptr = self.resolve_method(assembly, type_name, method)?;
        let code = unsafe { (self.api.compile_method)(method_ptr) };
        if code.is_null() {
            return Err(Error::Other(format!(
                "could not compile {}::{}",
                type_name, method
            )));
        }
        Ok(code)
    }

    /// Like [`method_pointer`](Self::method_pointer) but selects the overload
    /// with `param_count` parameters, so it works with overloaded methods.
    /// `mono_class_get_method_from_name` matches on name and arity natively.
    pub fn find_method(
        &self,
        assembly: &str,
        type_name: &str,
        method: &str,
        param_count: c_int,
    ) -> Result<*const c_void> {
        let method_ptr = self.resolve_method_arity(assembly, type_name, method, param_count)?;
        let code = unsafe { (self.api.compile_method)(method_ptr) };
        if code.is_null() {
            return Err(Error::Other(format!(
                "could not compile {}::{}({} params)",
                type_name, method, param_count
            )));
        }
        Ok(code)
    }

    /// Resolves a well-known corlib method to a native-callable pointer, using
    /// Mono's own corlib image (`mono_get_corlib`) rather than a loaded
    /// assembly. The type is `namespace.name`, the overload is picked by
    /// `arity` (`-1` matches any).
    #[cfg(feature = "hao")]
    pub fn corlib_method_pointer(
        &self,
        namespace: &str,
        name: &str,
        method: &str,
        arity: c_int,
    ) -> Result<*const c_void> {
        self.attach_thread();
        let corlib = unsafe { (self.api.get_corlib)() };
        if corlib.is_null() {
            return Err(Error::Other("mono_get_corlib returned null".into()));
        }
        let (namespace_c, name_c, method_c) =
            (cstring(namespace)?, cstring(name)?, cstring(method)?);
        unsafe {
            let class = (self.api.class_from_name)(corlib, namespace_c.as_ptr(), name_c.as_ptr());
            if class.is_null() {
                return Err(Error::NotFound(format!(
                    "corlib type {}.{}",
                    namespace, name
                )));
            }
            let method_ptr = (self.api.class_get_method_from_name)(class, method_c.as_ptr(), arity);
            if method_ptr.is_null() {
                return Err(Error::NotFound(format!(
                    "corlib method {}.{}::{}",
                    namespace, name, method
                )));
            }
            let code = (self.api.compile_method)(method_ptr);
            if code.is_null() {
                return Err(Error::Other(format!(
                    "could not compile corlib {}::{}",
                    name, method
                )));
            }
            Ok(code)
        }
    }

    /// Returns the full names (`namespace.name`, or bare `name` when the type
    /// has no namespace) of every type in a loaded assembly, by walking the
    /// `TypeDef` metadata table.
    pub fn type_names(&self, assembly: &str) -> Result<Vec<String>> {
        self.attach_thread();
        let image = self.image(assembly)?;
        let rows = unsafe { (self.api.image_get_table_rows)(image, MONO_TABLE_TYPEDEF) };
        let mut out = Vec::new();
        // Row 1 is the compiler-synthesised `<Module>` type; real types start at 2.
        for row in 2..=rows.max(0) as u32 {
            let class = unsafe { (self.api.class_get)(image, MONO_TOKEN_TYPE_DEF | row) };
            if class.is_null() {
                continue;
            }
            let namespace = cstr(unsafe { (self.api.class_get_namespace)(class) });
            let name = cstr(unsafe { (self.api.class_get_name)(class) });
            out.push(if namespace.is_empty() {
                name
            } else {
                format!("{}.{}", namespace, name)
            });
        }
        Ok(out)
    }

    /// Returns the names of every method declared on a type in a loaded
    /// assembly, by iterating the class with `mono_class_get_methods`.
    pub fn method_names(&self, assembly: &str, type_name: &str) -> Result<Vec<String>> {
        self.attach_thread();
        let class = self.class(assembly, type_name)?;
        let mut out = Vec::new();
        // `iter` must start null; Mono advances it and returns null when done.
        let mut iter: Ptr = std::ptr::null_mut();
        loop {
            let method = unsafe { (self.api.class_get_methods)(class, &mut iter) };
            if method.is_null() {
                break;
            }
            out.push(cstr(unsafe { (self.api.method_get_name)(method) }));
        }
        Ok(out)
    }
}

/// Whether a method's parameter types (`actual`, as Mono names them) start
/// with `leading`, comparing through [`same_type_name`].
fn params_match(actual: &[String], leading: &[&str]) -> bool {
    leading.len() <= actual.len()
        && actual
            .iter()
            .zip(leading)
            .all(|(a, l)| same_type_name(a, l))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn params_match_by_full_name_and_alias() {
        let blit = names(&["UnityEngine.Texture", "UnityEngine.RenderTexture"]);
        assert!(params_match(
            &blit,
            &["UnityEngine.Texture", "UnityEngine.RenderTexture"]
        ));
        assert!(!params_match(
            &blit,
            &["UnityEngine.Texture", "UnityEngine.Material"]
        ));
        // A prefix only checks the leading parameters.
        assert!(params_match(&blit, &["UnityEngine.Texture"]));
        assert!(params_match(&blit, &[]));
        // Aliases resolve either way round.
        let ints = names(&["int", "System.Int32"]);
        assert!(params_match(&ints, &["System.Int32", "int"]));
        let natives = names(&["System.IntPtr", "System.UIntPtr", "System.Object"]);
        assert!(params_match(&natives, &["nint", "uintptr", "object"]));
        // Only a keyword or a `System` name spells a primitive.
        assert!(!params_match(&names(&["Game.Int32"]), &["int"]));
        assert!(!params_match(&names(&["Int32"]), &["int"]));
        // Asking for more parameters than the method has never matches.
        assert!(!params_match(&names(&["int"]), &["int", "int"]));
    }
}
