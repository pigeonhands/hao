//! What Mono knows of a method by its code, for
//! [`Runtime::native_signature`](crate::Runtime::native_signature).

use std::ffi::c_int;

use native::{Library, Type};

use super::element_type::*;
use super::invoked_method::SignatureApi;
use super::{cstr, Mono, Ptr};
use crate::error::{Error, Result};
use crate::native_signature::{
    DescribedMethod, DescribedStruct, DescribedType, StructHandle, StructSize,
};

/// `FieldAttributes.Static`; a literal field has it too.
const STATIC_FIELD: u32 = 0x10;
/// What comes before the fields in an object, which a field's offset counts
/// for a struct as well: the vtable pointer and the monitor.
const OBJECT_HEADER: usize = 2 * size_of::<usize>();

/// Mono's functions for finding a method by its code and for walking a
/// class's fields.
#[derive(Clone, Copy)]
pub(super) struct DescribedCodeApi {
    jit_info_table_find: unsafe extern "C" fn(Ptr, Ptr) -> Ptr,
    jit_info_get_method: unsafe extern "C" fn(Ptr) -> Ptr,
    class_get_fields: unsafe extern "C" fn(Ptr, *mut Ptr) -> Ptr,
    field_get_type: unsafe extern "C" fn(Ptr) -> Ptr,
    field_get_flags: unsafe extern "C" fn(Ptr) -> u32,
}

impl DescribedCodeApi {
    /// The functions, when `library` exports them all.
    pub(super) fn resolve(library: &Library) -> Option<Self> {
        // SAFETY: the signatures are those of Mono's embedding API.
        unsafe {
            Some(Self {
                jit_info_table_find: *library.get("mono_jit_info_table_find").ok()?,
                jit_info_get_method: *library.get("mono_jit_info_get_method").ok()?,
                class_get_fields: *library.get("mono_class_get_fields").ok()?,
                field_get_type: *library.get("mono_field_get_type").ok()?,
                field_get_flags: *library.get("mono_field_get_flags").ok()?,
            })
        }
    }
}

impl Mono {
    fn description_apis(&self) -> Result<(&SignatureApi, &DescribedCodeApi)> {
        self.signatures
            .as_ref()
            .zip(self.described_code.as_ref())
            .ok_or_else(|| {
                Error::Other("this Mono does not export what describes a method's code".into())
            })
    }

    pub(super) fn describe_method_of_code(&self, code: usize) -> Result<DescribedMethod> {
        let (signatures, api) = self.description_apis()?;
        // A game's code is compiled in a domain of its own, which its threads
        // are in.
        let domains = [unsafe { (self.api.domain_get)() }, self.domain];
        // SAFETY (each call below): the runtime is running and the thread
        // attached; what it returns lives as long as the assembly is loaded.
        let info = domains
            .into_iter()
            .filter(|domain| !domain.is_null())
            .map(|domain| unsafe { (api.jit_info_table_find)(domain, code as Ptr) })
            .find(|info| !info.is_null())
            .ok_or_else(|| Error::NotFound(format!("a method with compiled code at {code:#x}")))?;
        let method = unsafe { (api.jit_info_get_method)(info) };
        let signature = if method.is_null() {
            std::ptr::null_mut()
        } else {
            unsafe { (self.api.method_signature)(method) }
        };
        if signature.is_null() {
            return Err(Error::Other(format!(
                "the method with code at {code:#x} has no signature"
            )));
        }
        let mut parameters = Vec::new();
        let mut next: Ptr = std::ptr::null_mut();
        loop {
            let ty = unsafe { (self.api.signature_get_params)(signature, &mut next) };
            if ty.is_null() {
                break;
            }
            parameters.push(self.described_type(signatures, ty));
        }
        let returned = unsafe { (signatures.return_type)(signature) };
        let returned_ref = (unsafe { (signatures.type_is_by_ref)(returned) } != 0)
            .then(|| self.described_value_type(signatures, returned));
        Ok(DescribedMethod {
            is_of_a_struct: false,
            is_static: unsafe { (signatures.is_instance)(signature) } == 0,
            parameters,
            returns: self.described_type(signatures, returned),
            returned_ref,
            first_object_before_hidden_return: true,
        })
    }

    pub(super) fn describe_struct(&self, structure: StructHandle) -> Result<DescribedStruct> {
        let (signatures, api) = self.description_apis()?;
        let class = structure.0 as Ptr;
        // SAFETY (each call below): the class is one `described_value_type`
        // got from the runtime, and the fields are its.
        let namespace = cstr(unsafe { (self.api.class_get_namespace)(class) });
        let name = cstr(unsafe { (self.api.class_get_name)(class) });
        let name = if namespace.is_empty() {
            name
        } else {
            format!("{namespace}.{name}")
        };
        let mut alignment = 0;
        let size = unsafe { (signatures.class_value_size)(class, &mut alignment) };
        let size = usize::try_from(size)
            .map_err(|_| Error::Other(format!("Mono gives `{name}` a size of {size}")))?;
        let mut fields = Vec::new();
        let mut next: Ptr = std::ptr::null_mut();
        loop {
            let field = unsafe { (api.class_get_fields)(class, &mut next) };
            if field.is_null() {
                break;
            }
            if unsafe { (api.field_get_flags)(field) } & STATIC_FIELD != 0 {
                continue;
            }
            let offset = unsafe { (self.api.field_get_offset)(field) } as usize;
            let offset = offset.checked_sub(OBJECT_HEADER).ok_or_else(|| {
                Error::Other(format!("Mono has not laid out the fields of `{name}`"))
            })?;
            let ty = unsafe { (api.field_get_type)(field) };
            fields.push((offset, self.described_type(signatures, ty)));
        }
        Ok(DescribedStruct {
            name,
            declared: None,
            size: StructSize::Exactly(size),
            fields,
        })
    }

    fn described_type(&self, api: &SignatureApi, ty: Ptr) -> DescribedType {
        // SAFETY: the caller has the type from the runtime.
        if unsafe { (api.type_is_by_ref)(ty) } != 0 {
            return DescribedType::ByRef;
        }
        self.described_value_type(api, ty)
    }

    /// `ty` described as if it were no `ref`: a `ref` type's kind and class
    /// are those of what it points to.
    fn described_value_type(&self, api: &SignatureApi, ty: Ptr) -> DescribedType {
        let not_native = |reason: &str| DescribedType::NotNative {
            type_name: self.type_name(ty),
            reason: reason.to_owned(),
        };
        // SAFETY (each call below): the caller has the type from the runtime,
        // and the classes are those of such types.
        let kind: c_int = unsafe { (api.type_kind)(ty) };
        DescribedType::Primitive(match kind {
            VOID => return DescribedType::Void,
            BOOLEAN => return DescribedType::Boolean,
            U1 => Type::U8,
            I1 => Type::I8,
            CHAR | U2 => Type::U16,
            I2 => Type::I16,
            I4 => Type::I32,
            U4 => Type::U32,
            I8 => Type::I64,
            U8 => Type::U64,
            NATIVE_INT => Type::isize(),
            NATIVE_UINT => Type::usize(),
            R4 => Type::F32,
            R8 => Type::F64,
            STRING | CLASS | OBJECT | SZARRAY | ARRAY => return DescribedType::Object,
            POINTER | FUNCTION_POINTER => return DescribedType::Pointer,
            VALUE_TYPE | GENERIC_INSTANCE => {
                let class = unsafe { (api.class_of_type)(ty) };
                if class.is_null() {
                    return not_native("the runtime has no class for it");
                }
                if unsafe { (api.class_is_value_type)(class) } == 0 {
                    return DescribedType::Object;
                }
                if unsafe { (api.class_is_enum)(class) } != 0 {
                    let underlying = unsafe { (api.class_enum_base_type)(class) };
                    return self.described_value_type(api, underlying);
                }
                return DescribedType::Struct(StructHandle(class as usize));
            }
            TYPE_PARAMETER | METHOD_TYPE_PARAMETER => {
                return not_native(
                    "a type parameter: the compiled code is shared between instantiations",
                );
            }
            TYPED_REFERENCE => return not_native("a TypedReference has no native layout"),
            _ => return not_native("a kind of type that isn't known"),
        })
    }
}
