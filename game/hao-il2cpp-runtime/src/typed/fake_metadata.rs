//! Classes, fields and methods described to the crate by a stand-in for the
//! runtime's metadata functions, for unit tests.

use std::ffi::{c_char, CStr, CString};

use native::Type;

use super::{element, native_layout::OBJECT_HEADER_SIZE};
use crate::{Api, Class, Il2Cpp, Method, Ptr, Result};

/// What the stand-in functions read behind an `Il2CppType*`.
pub(crate) struct FakeType {
    pub(crate) element: i32,
    pub(crate) by_reference: bool,
    pub(crate) class: *const FakeClass,
}

/// Behind an `Il2CppClass*`.
pub(crate) struct FakeClass {
    pub(crate) namespace: &'static CStr,
    pub(crate) name: CString,
    pub(crate) is_value_type: bool,
    /// The class it derives from; null for `System.Object`.
    pub(crate) parent: *const FakeClass,
    /// The underlying type, for an enum.
    pub(crate) enum_base: *const FakeType,
    pub(crate) fields: Vec<FakeField>,
    pub(crate) value_size: i32,
    pub(crate) alignment: u32,
    /// The class's own type.
    pub(crate) this_type: *const FakeType,
}

/// Behind a `FieldInfo*`.
pub(crate) struct FakeField {
    pub(crate) name: CString,
    /// From the start of a boxed object, as the runtime counts.
    pub(crate) offset: usize,
    pub(crate) is_static: bool,
    pub(crate) field_type: *const FakeType,
}

/// Behind a `MethodInfo*`.
#[repr(C)]
pub(crate) struct FakeMethod {
    /// Comes first, as in the runtime's own. Not to be called.
    pub(crate) code: Ptr,
    pub(crate) is_instance: bool,
    pub(crate) parameters: Vec<*const FakeType>,
    /// The type whose class declares the method, if that matters.
    pub(crate) declaring_type: *const FakeType,
    pub(crate) return_type: *const FakeType,
}

pub(crate) fn leak<T>(value: T) -> &'static T {
    Box::leak(Box::new(value))
}

pub(crate) fn primitive(element: i32) -> *const FakeType {
    leak(FakeType {
        element,
        by_reference: false,
        class: std::ptr::null(),
    })
}

/// [`primitive`], with a class that tells the type, as the runtime's have.
pub(crate) fn primitive_with_class(element: i32) -> *const FakeType {
    let class = Box::leak(Box::new(FakeClass {
        namespace: c"System",
        name: c"Primitive".to_owned(),
        is_value_type: true,
        parent: system_class("ValueType"),
        enum_base: std::ptr::null(),
        fields: Vec::new(),
        value_size: 0,
        alignment: 0,
        this_type: std::ptr::null(),
    }));
    let this_type = leak(FakeType {
        element,
        by_reference: false,
        class,
    });
    class.this_type = this_type;
    this_type
}

pub(crate) fn by_reference(to: *const FakeType) -> *const FakeType {
    let to = unsafe { &*to };
    leak(FakeType {
        element: to.element,
        by_reference: true,
        class: to.class,
    })
}

/// One of the classes other classes derive from: `System.Object`,
/// `System.ValueType` or `System.Enum`. None of them is a value type.
fn system_class(name: &str) -> *const FakeClass {
    let parent = match name {
        "ValueType" => system_class("Object"),
        "Enum" => system_class("ValueType"),
        _ => std::ptr::null(),
    };
    leak(FakeClass {
        namespace: c"System",
        name: CString::new(name).unwrap(),
        is_value_type: false,
        parent,
        enum_base: std::ptr::null(),
        fields: Vec::new(),
        value_size: 0,
        alignment: 0,
        this_type: std::ptr::null(),
    })
}

/// A value type (or, with `is_value_type` off, a class) with instance
/// fields at `fields` (name, offset in a value, type), and its type.
pub(crate) fn class_of(
    name: &str,
    is_value_type: bool,
    fields: &[(&str, usize, *const FakeType)],
    value_size: i32,
    alignment: u32,
) -> *const FakeType {
    let mut fields: Vec<FakeField> = fields
        .iter()
        .map(|&(name, offset, field_type)| FakeField {
            name: CString::new(name).unwrap(),
            offset: OBJECT_HEADER_SIZE + offset,
            is_static: false,
            field_type,
        })
        .collect();
    // A static field is no part of a value.
    fields.insert(
        0,
        FakeField {
            name: c"Shared".to_owned(),
            offset: 0,
            is_static: true,
            field_type: primitive(element::I8),
        },
    );
    let base = if is_value_type { "ValueType" } else { "Object" };
    let class = Box::leak(Box::new(FakeClass {
        namespace: c"Game",
        name: CString::new(name).unwrap(),
        is_value_type,
        parent: system_class(base),
        enum_base: std::ptr::null(),
        fields,
        value_size,
        alignment,
        this_type: std::ptr::null(),
    }));
    let this_type = leak(FakeType {
        element: if is_value_type {
            element::VALUETYPE
        } else {
            element::CLASS
        },
        by_reference: false,
        class,
    });
    class.this_type = this_type;
    this_type
}

/// A field on its own, `offset` bytes into an object.
pub(crate) fn fake_field(
    name: &CStr,
    offset: usize,
    is_static: bool,
    field_type: *const FakeType,
) -> *const FakeField {
    leak(FakeField {
        name: name.to_owned(),
        offset,
        is_static,
        field_type,
    })
}

pub(crate) fn enum_of(name: &str, underlying: i32) -> *const FakeType {
    let base = primitive(underlying);
    let size = unsafe { native_type_of(base) }.unwrap().size();
    let this_type = class_of(
        name,
        true,
        &[("value__", 0, base)],
        size as i32,
        size as u32,
    );
    let class = unsafe { (*this_type).class.cast_mut() };
    unsafe {
        (*class).enum_base = base;
        (*class).parent = system_class("Enum");
    }
    this_type
}

unsafe extern "C" fn type_get_type(il2cpp_type: Ptr) -> i32 {
    unsafe { &*(il2cpp_type as *const FakeType) }.element
}
unsafe extern "C" fn type_is_byref(il2cpp_type: Ptr) -> bool {
    unsafe { &*(il2cpp_type as *const FakeType) }.by_reference
}
unsafe extern "C" fn class_from_type(il2cpp_type: Ptr) -> Ptr {
    unsafe { &*(il2cpp_type as *const FakeType) }.class as Ptr
}
unsafe extern "C" fn type_get_name(il2cpp_type: Ptr) -> *mut c_char {
    let fake = unsafe { &*(il2cpp_type as *const FakeType) };
    let name = match unsafe { fake.class.as_ref() } {
        Some(class) => class.name.clone(),
        None => CString::new(format!("element {:#x}", fake.element)).unwrap(),
    };
    name.into_raw()
}
unsafe extern "C" fn free(pointer: *mut std::ffi::c_void) {
    drop(unsafe { CString::from_raw(pointer.cast()) });
}
unsafe extern "C" fn class_get_name(class: Ptr) -> *const c_char {
    unsafe { &*(class as *const FakeClass) }.name.as_ptr()
}
unsafe extern "C" fn class_get_namespace(class: Ptr) -> *const c_char {
    unsafe { &*(class as *const FakeClass) }.namespace.as_ptr()
}
unsafe extern "C" fn class_get_parent(class: Ptr) -> Ptr {
    unsafe { &*(class as *const FakeClass) }.parent as Ptr
}
unsafe extern "C" fn class_get_type(class: Ptr) -> Ptr {
    unsafe { &*(class as *const FakeClass) }.this_type as Ptr
}
unsafe extern "C" fn class_is_valuetype(class: Ptr) -> bool {
    unsafe { &*(class as *const FakeClass) }.is_value_type
}
unsafe extern "C" fn class_is_enum(class: Ptr) -> bool {
    !unsafe { &*(class as *const FakeClass) }.enum_base.is_null()
}
unsafe extern "C" fn class_enum_basetype(class: Ptr) -> Ptr {
    unsafe { &*(class as *const FakeClass) }.enum_base as Ptr
}
unsafe extern "C" fn class_value_size(class: Ptr, alignment: *mut u32) -> i32 {
    let class = unsafe { &*(class as *const FakeClass) };
    unsafe { *alignment = class.alignment };
    class.value_size
}
/// The iterator is the index of the next field, as a pointer.
unsafe extern "C" fn class_get_fields(class: Ptr, iter: *mut Ptr) -> Ptr {
    let class = unsafe { &*(class as *const FakeClass) };
    let index = unsafe { *iter } as usize;
    unsafe { *iter = (index + 1) as Ptr };
    match class.fields.get(index) {
        Some(field) => (field as *const FakeField).cast_mut().cast(),
        None => std::ptr::null_mut(),
    }
}
unsafe extern "C" fn field_get_name(field: Ptr) -> *const c_char {
    unsafe { &*(field as *const FakeField) }.name.as_ptr()
}
unsafe extern "C" fn field_get_type(field: Ptr) -> Ptr {
    unsafe { &*(field as *const FakeField) }.field_type as Ptr
}
unsafe extern "C" fn field_get_flags(field: Ptr) -> i32 {
    if unsafe { &*(field as *const FakeField) }.is_static {
        0x0010
    } else {
        0
    }
}
unsafe extern "C" fn field_get_offset(field: Ptr) -> usize {
    unsafe { &*(field as *const FakeField) }.offset
}
unsafe extern "C" fn method_get_name(_method: Ptr) -> *const c_char {
    c"Probe".as_ptr()
}
unsafe extern "C" fn method_is_instance(method: Ptr) -> bool {
    unsafe { &*(method as *const FakeMethod) }.is_instance
}
unsafe extern "C" fn method_get_param_count(method: Ptr) -> u32 {
    unsafe { &*(method as *const FakeMethod) }.parameters.len() as u32
}
unsafe extern "C" fn method_get_param(method: Ptr, index: u32) -> Ptr {
    unsafe { &*(method as *const FakeMethod) }.parameters[index as usize] as Ptr
}
/// Parameters are named `first`, `second` and `later`.
unsafe extern "C" fn method_get_param_name(_method: Ptr, index: u32) -> *const c_char {
    [c"first", c"second"]
        .get(index as usize)
        .unwrap_or(&c"later")
        .as_ptr()
}
unsafe extern "C" fn method_get_class(method: Ptr) -> Ptr {
    match unsafe { (*(method as *const FakeMethod)).declaring_type.as_ref() } {
        Some(declaring_type) => declaring_type.class as Ptr,
        None => std::ptr::null_mut(),
    }
}
unsafe extern "C" fn method_get_return_type(method: Ptr) -> Ptr {
    unsafe { &*(method as *const FakeMethod) }.return_type as Ptr
}

/// A runtime that answers questions about the types above, and aborts when
/// asked anything else.
pub(crate) fn il2cpp() -> &'static Il2Cpp {
    il2cpp_with(|_| {})
}

/// [`il2cpp`] with more of its functions replaced by `stub`.
pub(crate) fn il2cpp_with(stub: impl FnOnce(&mut Api)) -> &'static Il2Cpp {
    let mut api = Api::aborting_for_tests();
    api.il2cpp_type_get_type = type_get_type;
    api.il2cpp_type_is_byref = type_is_byref;
    api.il2cpp_class_from_type = class_from_type;
    api.il2cpp_type_get_class_or_element_class = class_from_type;
    api.il2cpp_type_get_name = type_get_name;
    api.il2cpp_free = free;
    api.il2cpp_class_get_name = class_get_name;
    api.il2cpp_class_get_namespace = class_get_namespace;
    api.il2cpp_class_get_parent = class_get_parent;
    api.il2cpp_class_get_type = class_get_type;
    api.il2cpp_class_is_valuetype = class_is_valuetype;
    api.il2cpp_class_is_enum = class_is_enum;
    api.il2cpp_class_enum_basetype = class_enum_basetype;
    api.il2cpp_class_value_size = class_value_size;
    api.il2cpp_class_get_fields = class_get_fields;
    api.il2cpp_field_get_name = field_get_name;
    api.il2cpp_field_get_type = field_get_type;
    api.il2cpp_field_get_flags = field_get_flags;
    api.il2cpp_field_get_offset = field_get_offset;
    api.il2cpp_method_get_name = method_get_name;
    api.il2cpp_method_is_instance = method_is_instance;
    api.il2cpp_method_get_param_count = method_get_param_count;
    api.il2cpp_method_get_param = method_get_param;
    api.il2cpp_method_get_param_name = method_get_param_name;
    api.il2cpp_method_get_class = method_get_class;
    api.il2cpp_method_get_return_type = method_get_return_type;
    stub(&mut api);
    leak(Il2Cpp::new(api, native::Library::current().unwrap()))
}

pub(crate) unsafe fn native_type_of(il2cpp_type: *const FakeType) -> Result<Type> {
    unsafe { il2cpp().native_type(il2cpp_type as Ptr) }
}

pub(crate) fn class(il2cpp_type: *const FakeType) -> Class {
    Class {
        il2cpp: il2cpp(),
        ptr: unsafe { (*il2cpp_type).class } as Ptr,
    }
}

pub(crate) fn method(
    is_instance: bool,
    parameters: &[*const FakeType],
    return_type: *const FakeType,
) -> Method {
    method_of(std::ptr::null(), is_instance, parameters, return_type)
}

pub(crate) fn method_of(
    declaring_type: *const FakeType,
    is_instance: bool,
    parameters: &[*const FakeType],
    return_type: *const FakeType,
) -> Method {
    Method {
        il2cpp: il2cpp(),
        ptr: (leak(FakeMethod {
            code: std::ptr::NonNull::dangling().as_ptr(),
            is_instance,
            parameters: parameters.to_vec(),
            declaring_type,
            return_type,
        }) as *const FakeMethod)
            .cast_mut()
            .cast(),
    }
}

pub(crate) fn vector3() -> *const FakeType {
    let float = primitive(element::R4);
    class_of(
        "Vector3",
        true,
        &[("x", 0, float), ("y", 4, float), ("z", 8, float)],
        12,
        4,
    )
}
