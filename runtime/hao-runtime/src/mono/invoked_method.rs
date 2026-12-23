//! What Mono knows of a method's signature, for calls through its invoke.

use std::{
    collections::HashMap,
    ffi::{c_char, c_int},
    sync::{Arc, Mutex, PoisonError},
};

use native::Library;

use super::{cstr, Mono, Ptr};
use crate::error::{Error, Result};
use crate::invoked_method::{InvokedMethod, PassedType};
use crate::{ManagedMethodName, MethodHandle};

/// Mono's functions for looking into a signature and the types in it.
#[derive(Clone, Copy)]
pub(super) struct SignatureApi {
    is_instance: unsafe extern "C" fn(Ptr) -> c_int,
    return_type: unsafe extern "C" fn(Ptr) -> Ptr,
    type_kind: unsafe extern "C" fn(Ptr) -> c_int,
    type_is_by_ref: unsafe extern "C" fn(Ptr) -> c_int,
    class_of_type: unsafe extern "C" fn(Ptr) -> Ptr,
    class_is_value_type: unsafe extern "C" fn(Ptr) -> c_int,
    class_is_enum: unsafe extern "C" fn(Ptr) -> c_int,
    class_enum_base_type: unsafe extern "C" fn(Ptr) -> Ptr,
    class_value_size: unsafe extern "C" fn(Ptr, *mut u32) -> i32,
}

impl SignatureApi {
    /// The functions, when `library` exports them all.
    pub(super) fn resolve(library: &Library) -> Option<Self> {
        // SAFETY: the signatures are those of Mono's embedding API.
        unsafe {
            Some(Self {
                is_instance: *library.get("mono_signature_is_instance").ok()?,
                return_type: *library.get("mono_signature_get_return_type").ok()?,
                type_kind: *library.get("mono_type_get_type").ok()?,
                type_is_by_ref: *library.get("mono_type_is_byref").ok()?,
                class_of_type: *library.get("mono_class_from_mono_type").ok()?,
                class_is_value_type: *library.get("mono_class_is_valuetype").ok()?,
                class_is_enum: *library.get("mono_class_is_enum").ok()?,
                class_enum_base_type: *library.get("mono_class_enum_basetype").ok()?,
                class_value_size: *library.get("mono_class_value_size").ok()?,
            })
        }
    }
}

/// The methods described so far, and why the others can't be. Locked only to
/// look one up or add it, never across a call into the runtime.
pub(super) type InvokedMethods =
    Mutex<HashMap<ManagedMethodName, std::result::Result<Arc<InvokedMethod>, String>>>;

impl Mono {
    /// The method `name` as an invoke needs it, looked up once.
    pub(super) fn invoked_method(&self, name: &ManagedMethodName) -> Result<Arc<InvokedMethod>> {
        let methods = || {
            self.invoked_methods
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
        };
        let known = methods().get(name).cloned();
        let described = known.unwrap_or_else(|| {
            let described = self
                .in_managed_code(|| self.describe_method(name))
                .map(Arc::new)
                .map_err(|error| error.to_string());
            methods().entry(name.clone()).or_insert(described).clone()
        });
        described.map_err(Error::Other)
    }

    fn describe_method(&self, name: &ManagedMethodName) -> Result<InvokedMethod> {
        let Some(api) = &self.signatures else {
            return Err(Error::Other(
                "this Mono does not export what describes a signature".into(),
            ));
        };
        let method = self.declared_method(name)?;
        // SAFETY (each call below): the method, its signature and their
        // types are the runtime's own, which it keeps as long as the
        // assembly is loaded.
        let signature = unsafe { (self.api.method_signature)(method) };
        if signature.is_null() {
            return Err(Error::Other(format!("`{name}` has no signature")));
        }
        let mut parameters = Vec::new();
        let mut next: Ptr = std::ptr::null_mut();
        loop {
            let ty = unsafe { (self.api.signature_get_params)(signature, &mut next) };
            if ty.is_null() {
                break;
            }
            let passed = self.passed_type(api, ty)?.ok_or_else(|| {
                Error::Other(format!(
                    "parameter {} of `{name}` is `{}`, which an invoke does not take",
                    parameters.len(),
                    self.type_name(ty)
                ))
            })?;
            parameters.push(passed);
        }
        let ty = unsafe { (api.return_type)(signature) };
        let is_by_ref = unsafe { (api.type_is_by_ref)(ty) } != 0;
        let returns = if !is_by_ref && unsafe { (api.type_kind)(ty) } == VOID {
            None
        } else {
            match self.passed_type(api, ty)? {
                // An invoke returns what a `ref` leads to, not the `ref`.
                Some(passed) if !is_by_ref => Some(passed),
                Some(_) | None => {
                    return Err(Error::Other(format!(
                        "`{name}` returns `{}`, which an invoke does not return",
                        self.type_name(ty)
                    )))
                }
            }
        };
        Ok(InvokedMethod {
            handle: MethodHandle::new(method as usize),
            name: name.to_string(),
            is_instance: unsafe { (api.is_instance)(signature) } != 0,
            parameters,
            returns,
        })
    }

    /// The one method of that name (and number of parameters) the type
    /// itself declares.
    fn declared_method(&self, name: &ManagedMethodName) -> Result<Ptr> {
        let class = self.class(&name.assembly, &name.type_name.replace('+', "/"))?;
        let mut found = None;
        let mut next: Ptr = std::ptr::null_mut();
        loop {
            // SAFETY (each): the class and its methods are the runtime's.
            let method = unsafe { (self.api.class_get_methods)(class, &mut next) };
            if method.is_null() {
                break;
            }
            if cstr(unsafe { (self.api.method_get_name)(method) }) != name.method {
                continue;
            }
            if let Some(count) = name.param_count {
                let signature = unsafe { (self.api.method_signature)(method) };
                if signature.is_null()
                    || unsafe { (self.api.signature_get_param_count)(signature) } as usize != count
                {
                    continue;
                }
            }
            if found.replace(method).is_some() {
                return Err(Error::Other(format!(
                    "`{name}` is ambiguous: several overloads match"
                )));
            }
        }
        found.ok_or_else(|| Error::NotFound(format!("method {name}")))
    }

    /// How a value of the type `ty` is passed to an invoke and returned from
    /// one; `None` for one that can't be.
    fn passed_type(&self, api: &SignatureApi, ty: Ptr) -> Result<Option<PassedType>> {
        // SAFETY (each call below): `ty` is a type of a loaded method's
        // signature, and the classes are those of such types.
        if unsafe { (api.type_is_by_ref)(ty) } != 0 {
            return Ok(Some(PassedType::Address));
        }
        let integer =
            |size: usize, is_signed: bool| Ok(Some(PassedType::Integer { size, is_signed }));
        match unsafe { (api.type_kind)(ty) } {
            BOOLEAN | U1 => integer(1, false),
            I1 => integer(1, true),
            CHAR | U2 => integer(2, false),
            I2 => integer(2, true),
            I4 => integer(4, true),
            U4 => integer(4, false),
            I8 => integer(8, true),
            U8 => integer(8, false),
            NATIVE_INT => integer(size_of::<usize>(), true),
            NATIVE_UINT => integer(size_of::<usize>(), false),
            R4 => Ok(Some(PassedType::Float32)),
            R8 => Ok(Some(PassedType::Float64)),
            STRING | CLASS | OBJECT | SZARRAY | ARRAY => Ok(Some(PassedType::Object)),
            POINTER => Ok(Some(PassedType::Address)),
            VALUE_TYPE | GENERIC_INSTANCE => {
                let class = unsafe { (api.class_of_type)(ty) };
                if class.is_null() {
                    return Err(Error::Other("a type in the signature has no class".into()));
                }
                if unsafe { (api.class_is_value_type)(class) } == 0 {
                    return Ok(Some(PassedType::Object));
                }
                if unsafe { (api.class_is_enum)(class) } != 0 {
                    return self.passed_type(api, unsafe { (api.class_enum_base_type)(class) });
                }
                // An invoke takes and returns a `Nullable` boxed, which is
                // the value in it or null.
                if self.is_nullable(class) {
                    return Ok(None);
                }
                let mut alignment = 0;
                let size = unsafe { (api.class_value_size)(class, &mut alignment) };
                Ok(usize::try_from(size)
                    .ok()
                    .map(|size| PassedType::Struct { size }))
            }
            // A type parameter, a function pointer, a `TypedReference`.
            _ => Ok(None),
        }
    }

    fn is_nullable(&self, class: Ptr) -> bool {
        // SAFETY: the caller has the class from the runtime.
        let (namespace, name) = unsafe {
            (
                cstr((self.api.class_get_namespace)(class)),
                cstr((self.api.class_get_name)(class)),
            )
        };
        namespace == "System" && name == "Nullable`1"
    }

    /// The full name of the type `ty`.
    fn type_name(&self, ty: Ptr) -> String {
        // SAFETY: the caller has the type from the runtime, which makes the
        // name for this call.
        unsafe {
            let name: *mut c_char = (self.api.type_get_name)(ty);
            let text = cstr(name);
            if !name.is_null() {
                (self.api.free)(name.cast());
            }
            text
        }
    }
}

// The element types of ECMA-335 II.23.1.16, as `mono_type_get_type` gives
// them.
const VOID: c_int = 0x01;
const BOOLEAN: c_int = 0x02;
const CHAR: c_int = 0x03;
const I1: c_int = 0x04;
const U1: c_int = 0x05;
const I2: c_int = 0x06;
const U2: c_int = 0x07;
const I4: c_int = 0x08;
const U4: c_int = 0x09;
const I8: c_int = 0x0a;
const U8: c_int = 0x0b;
const R4: c_int = 0x0c;
const R8: c_int = 0x0d;
const STRING: c_int = 0x0e;
const POINTER: c_int = 0x0f;
const VALUE_TYPE: c_int = 0x11;
const CLASS: c_int = 0x12;
const ARRAY: c_int = 0x14;
const GENERIC_INSTANCE: c_int = 0x15;
const NATIVE_INT: c_int = 0x18;
const NATIVE_UINT: c_int = 0x19;
const OBJECT: c_int = 0x1c;
const SZARRAY: c_int = 0x1d;
