//! The `il2cpp_*` functions exported by the game binary.

use std::ffi::{c_char, c_void};

use native::Library;

use crate::error::{Error, Result};

/// An untyped pointer into the Il2Cpp runtime: a domain, image, class,
/// method, field, type or object, depending on the function.
pub type Ptr = *mut c_void;

macro_rules! api {
    ($($name:ident: fn($($arg:ty),*) $(-> $ret:ty)?;)*) => {
        /// Function pointers into the game's Il2Cpp runtime.
        #[allow(non_snake_case)]
        pub struct Api {
            $(
                #[doc = concat!("The game's `", stringify!($name), "` export.")]
                pub $name: unsafe extern "C" fn($($arg),*) $(-> $ret)?,)*
        }

        impl Api {
            /// Every function aborts the process; tests replace the ones they use.
            #[cfg(test)]
            pub(crate) fn aborting_for_tests() -> Self {
                unsafe extern "C" fn not_stubbed() {
                    std::process::abort()
                }
                unsafe {
                    Self {
                        $($name: std::mem::transmute::<
                            unsafe extern "C" fn(),
                            unsafe extern "C" fn($($arg),*) $(-> $ret)?,
                        >(not_stubbed),)*
                    }
                }
            }

            pub(crate) fn load(library: &Library) -> Result<Self> {
                unsafe {
                    Ok(Self {
                        $($name: *library
                            .get(stringify!($name))
                            .map_err(|e| Error::MissingExport(stringify!($name), e))?,)*
                    })
                }
            }
        }
    };
}

api! {
    il2cpp_init: fn(*const c_char) -> i32;
    il2cpp_set_data_dir: fn(*const c_char);
    il2cpp_domain_get: fn() -> Ptr;
    il2cpp_get_corlib: fn() -> Ptr;
    il2cpp_thread_attach: fn(Ptr) -> Ptr;
    il2cpp_thread_current: fn() -> Ptr;
    il2cpp_thread_detach: fn(Ptr);
    il2cpp_domain_assembly_open: fn(Ptr, *const c_char) -> Ptr;
    il2cpp_assembly_get_image: fn(Ptr) -> Ptr;
    il2cpp_class_from_name: fn(Ptr, *const c_char, *const c_char) -> Ptr;
    il2cpp_class_get_name: fn(Ptr) -> *const c_char;
    il2cpp_class_get_namespace: fn(Ptr) -> *const c_char;
    il2cpp_class_get_parent: fn(Ptr) -> Ptr;
    il2cpp_class_is_subclass_of: fn(Ptr, Ptr, bool) -> bool;
    il2cpp_class_from_type: fn(Ptr) -> Ptr;
    il2cpp_class_get_element_class: fn(Ptr) -> Ptr;
    il2cpp_class_value_size: fn(Ptr, *mut u32) -> i32;
    il2cpp_class_get_method_from_name: fn(Ptr, *const c_char, i32) -> Ptr;
    il2cpp_class_get_field_from_name: fn(Ptr, *const c_char) -> Ptr;
    il2cpp_class_get_fields: fn(Ptr, *mut Ptr) -> Ptr;
    il2cpp_field_get_name: fn(Ptr) -> *const c_char;
    il2cpp_field_get_type: fn(Ptr) -> Ptr;
    il2cpp_field_get_flags: fn(Ptr) -> i32;
    il2cpp_field_get_offset: fn(Ptr) -> usize;
    il2cpp_field_static_get_value: fn(Ptr, *mut c_void);
    il2cpp_field_static_set_value: fn(Ptr, *mut c_void);
    il2cpp_method_get_name: fn(Ptr) -> *const c_char;
    il2cpp_method_get_token: fn(Ptr) -> u32;
    il2cpp_object_get_class: fn(Ptr) -> Ptr;
    il2cpp_string_new: fn(*const c_char) -> Ptr;
    il2cpp_string_chars: fn(Ptr) -> *const u16;
    il2cpp_string_length: fn(Ptr) -> i32;
    il2cpp_method_get_class: fn(Ptr) -> Ptr;
    il2cpp_method_get_param_count: fn(Ptr) -> u32;
    il2cpp_method_get_param: fn(Ptr, u32) -> Ptr;
    il2cpp_method_get_param_name: fn(Ptr, u32) -> *const c_char;
    il2cpp_method_get_return_type: fn(Ptr) -> Ptr;
    il2cpp_method_is_instance: fn(Ptr) -> bool;
    il2cpp_type_get_type: fn(Ptr) -> i32;
    il2cpp_type_is_byref: fn(Ptr) -> bool;
    il2cpp_type_get_name: fn(Ptr) -> *mut c_char;
    il2cpp_class_get_methods: fn(Ptr, *mut Ptr) -> Ptr;
    il2cpp_runtime_invoke: fn(Ptr, Ptr, *mut Ptr, *mut Ptr) -> Ptr;
    il2cpp_type_get_class_or_element_class: fn(Ptr) -> Ptr;
    il2cpp_class_is_valuetype: fn(Ptr) -> bool;
    il2cpp_class_is_enum: fn(Ptr) -> bool;
    il2cpp_class_enum_basetype: fn(Ptr) -> Ptr;
    il2cpp_class_get_type: fn(Ptr) -> Ptr;
    il2cpp_type_get_object: fn(Ptr) -> Ptr;
    il2cpp_object_new: fn(Ptr) -> Ptr;
    // A handle is 32 bits wide in older runtimes and a pointer in newer
    // ones. It is only ever handed back to the two functions below, which
    // read the width they wrote, so the wider type carries both.
    il2cpp_gchandle_new: fn(Ptr, bool) -> Ptr;
    il2cpp_gchandle_get_target: fn(Ptr) -> Ptr;
    il2cpp_gchandle_free: fn(Ptr);
    il2cpp_array_length: fn(Ptr) -> u32;
    il2cpp_array_element_size: fn(Ptr) -> i32;
    il2cpp_array_new: fn(Ptr, usize) -> Ptr;
    il2cpp_domain_get_assemblies: fn(Ptr, *mut usize) -> *mut Ptr;
    il2cpp_image_get_class_count: fn(Ptr) -> usize;
    il2cpp_image_get_class: fn(Ptr, usize) -> Ptr;
    il2cpp_image_get_name: fn(Ptr) -> *const c_char;
    il2cpp_object_unbox: fn(Ptr) -> Ptr;
    il2cpp_free: fn(*mut c_void);
}
