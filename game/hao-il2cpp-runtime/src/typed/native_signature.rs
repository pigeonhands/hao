//! The C signature of a compiled method and the C layout of a value type:
//! what code needs to call a method's compiled code itself, or to read a
//! struct argument out of the registers a hook saved.
//!
//! IL2CPP compiles each managed method to a C function. Its arguments are
//! `this` (for an instance method), the declared parameters, and a trailing
//! `MethodInfo*`. A parameter passed by reference is a pointer; a reference
//! type is a pointer; an enum is its underlying integer; any other value
//! type is a struct of its instance fields, passed by value as the
//! platform's calling convention passes such a struct. Whether the return
//! value comes back through a hidden pointer follows from the return type
//! in the same way, which [`native::abi::CallPlan`] works out from the
//! signature.

use native::{abi::Flavor, types::Signature, Type};

use super::native_layout::{native_convention, native_type, OBJECT_HEADER_SIZE};
use crate::{Class, Error, Il2Cpp, Method, Ptr, Result};

/// The compiler rules the game's code follows on this platform, for
/// [`native::abi::CallPlan::new`] with a [`Method::native_signature`]: the
/// Microsoft compiler's on Windows, the System V ones elsewhere.
pub fn native_abi_flavor() -> Flavor {
    native_convention(hooking::RegisterConvention::host()).1
}

/// One instance field of a value type, in a [`ValueLayout`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValueField {
    /// The field's name as declared.
    pub name: String,
    /// The byte offset from the start of the value. (A boxed value's fields
    /// are an object header further in, which is what
    /// [`Field::offset`](crate::Field::offset) counts from.)
    pub offset: usize,
    /// The field's size in bytes.
    pub size: usize,
    /// The C type the field is compiled to.
    pub native_type: Type,
}

/// How compiled code lays out a value type: [`Class::value_layout`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValueLayout {
    /// The size of a value in bytes.
    pub size: usize,
    /// The alignment of a value in bytes.
    pub alignment: usize,
    /// The instance fields, in the order the class declares them. An enum
    /// has one, its `value__`.
    pub fields: Vec<ValueField>,
    /// The C type a value is passed and returned as: a struct of the fields,
    /// or the underlying integer for an enum.
    pub native_type: Type,
}

impl Il2Cpp {
    /// The C type compiled code passes a value of `il2cpp_type` (an
    /// `Il2CppType*`, such as a parameter's or a field's) as: a pointer for
    /// a by-reference type and for a reference type, the integer or float
    /// for a primitive, the underlying integer for an enum, and a struct of
    /// its instance fields for any other value type.
    /// [`Error::NoNativeLayout`] for a type this cannot lay out (a
    /// `TypedReference`, or value types nested too deep).
    ///
    /// # Safety
    /// `il2cpp_type` is a live `Il2CppType*` of this runtime.
    pub unsafe fn native_type(&self, il2cpp_type: Ptr) -> Result<Type> {
        native_type(self, il2cpp_type, hooking::RegisterConvention::host())
            .ok_or_else(|| self.no_native_layout(il2cpp_type))
    }

    /// The error for a type that could not be laid out.
    fn no_native_layout(&self, il2cpp_type: Ptr) -> Error {
        let name = (!il2cpp_type.is_null())
            .then(|| self.type_name(il2cpp_type))
            .flatten();
        Error::NoNativeLayout(name.unwrap_or_else(|| "a null type".to_owned()))
    }
}

impl Class {
    /// How compiled code lays out a value of this value type: its size and
    /// alignment, each instance field's offset, size and C type, and the C
    /// type the whole value is passed as. [`Error::NoNativeLayout`] for a
    /// class that is not a value type, or has a field this cannot lay out.
    pub fn value_layout(&self) -> Result<ValueLayout> {
        let api = self.il2cpp.api();
        let no_layout = || Error::NoNativeLayout(format!("{}.{}", self.namespace(), self.name()));
        if !unsafe { (api.il2cpp_class_is_valuetype)(self.ptr) } {
            return Err(no_layout());
        }
        let class_type = unsafe { (api.il2cpp_class_get_type)(self.ptr) };
        // SAFETY: the class's own type.
        let native_type = unsafe { self.il2cpp.native_type(class_type) }?;
        let convention = hooking::RegisterConvention::host();
        let (call_convention, flavor) = native_convention(convention);
        let data_model = flavor.data_model(call_convention);
        let mut fields = Vec::new();
        for field in self.fields().filter(|field| !field.is_static()) {
            let field_type = unsafe { (api.il2cpp_field_get_type)(field.as_ptr()) };
            // SAFETY: the field's own type.
            let native_type = unsafe { self.il2cpp.native_type(field_type) }?;
            fields.push(ValueField {
                name: field.name().to_owned(),
                offset: field
                    .offset()
                    .checked_sub(OBJECT_HEADER_SIZE)
                    .ok_or_else(no_layout)?,
                size: native_type.layout(data_model).size,
                native_type,
            });
        }
        let mut alignment = 0u32;
        let size = unsafe { (api.il2cpp_class_value_size)(self.ptr, &mut alignment) };
        Ok(ValueLayout {
            size: usize::try_from(size).map_err(|_| no_layout())?,
            alignment: alignment as usize,
            fields,
            native_type,
        })
    }
}

impl Method {
    /// The C signature of the method's compiled code under this platform's
    /// calling convention: a pointer for `this` first if the method is an
    /// instance method, then each declared parameter as
    /// [`Il2Cpp::native_type`] gives it, then the trailing `MethodInfo*`
    /// every compiled method takes; and the return type likewise.
    ///
    /// Where each argument goes, and whether the result is returned through
    /// a hidden pointer, is [`native::abi::CallPlan::new`] of this signature
    /// and [`native_abi_flavor`].
    ///
    /// [`Error::NoNativeLayout`] names the first parameter or return type
    /// that cannot be laid out.
    pub fn native_signature(&self) -> Result<Signature> {
        let api = self.il2cpp.api();
        let (call_convention, _) = native_convention(hooking::RegisterConvention::host());
        let mut builder = Signature::builder().conv(call_convention);
        if self.is_instance() {
            builder = builder.arg(Type::Pointer);
        }
        for index in 0..self.parameter_count() {
            let parameter_type = unsafe { (api.il2cpp_method_get_param)(self.ptr, index) };
            // SAFETY: the method's own parameter type.
            builder = builder.arg(unsafe { self.il2cpp.native_type(parameter_type) }?);
        }
        // The `MethodInfo*`.
        builder = builder.arg(Type::Pointer);
        let return_type = unsafe { (api.il2cpp_method_get_return_type)(self.ptr) };
        // SAFETY: the method's own return type.
        let return_type = unsafe { self.il2cpp.native_type(return_type) }?;
        builder
            .ret(return_type)
            .build()
            .map_err(|error| Error::NoNativeLayout(format!("{}: {error}", self.signature())))
    }
}

#[cfg(test)]
mod tests {
    //! Classes, fields and methods described to the crate by a stand-in for
    //! the runtime's metadata functions.

    use std::ffi::{c_char, CString};

    use native::abi::{CallPlan, RetPlan};

    use super::*;
    use crate::{api::Api, typed::element, NativeKind};

    /// What the stand-in functions read behind an `Il2CppType*`.
    struct FakeType {
        element: i32,
        by_reference: bool,
        class: *const FakeClass,
    }

    /// Behind an `Il2CppClass*`.
    struct FakeClass {
        name: CString,
        is_value_type: bool,
        /// The underlying type, for an enum.
        enum_base: *const FakeType,
        fields: Vec<FakeField>,
        value_size: i32,
        alignment: u32,
        /// The class's own type.
        this_type: *const FakeType,
    }

    /// Behind a `FieldInfo*`.
    struct FakeField {
        name: CString,
        /// From the start of a boxed object, as the runtime counts.
        offset: usize,
        is_static: bool,
        field_type: *const FakeType,
    }

    /// Behind a `MethodInfo*`.
    struct FakeMethod {
        is_instance: bool,
        parameters: Vec<*const FakeType>,
        /// The type whose class declares the method, if that matters.
        declaring_type: *const FakeType,
        return_type: *const FakeType,
    }

    fn leak<T>(value: T) -> &'static T {
        Box::leak(Box::new(value))
    }

    fn primitive(element: i32) -> *const FakeType {
        leak(FakeType {
            element,
            by_reference: false,
            class: std::ptr::null(),
        })
    }

    fn by_reference(to: *const FakeType) -> *const FakeType {
        let to = unsafe { &*to };
        leak(FakeType {
            element: to.element,
            by_reference: true,
            class: to.class,
        })
    }

    /// A value type (or, with `is_value_type` off, a class) with instance
    /// fields at `fields` (name, offset in a value, type), and its type.
    fn class_of(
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
        let class = Box::leak(Box::new(FakeClass {
            name: CString::new(name).unwrap(),
            is_value_type,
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

    fn enum_of(name: &str, underlying: i32) -> *const FakeType {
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
        unsafe { (*class).enum_base = base };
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
    unsafe extern "C" fn class_get_namespace(_class: Ptr) -> *const c_char {
        c"Game".as_ptr()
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

    fn il2cpp() -> &'static Il2Cpp {
        let mut api = Api::aborting_for_tests();
        api.il2cpp_type_get_type = type_get_type;
        api.il2cpp_type_is_byref = type_is_byref;
        api.il2cpp_class_from_type = class_from_type;
        api.il2cpp_type_get_class_or_element_class = class_from_type;
        api.il2cpp_type_get_name = type_get_name;
        api.il2cpp_free = free;
        api.il2cpp_class_get_name = class_get_name;
        api.il2cpp_class_get_namespace = class_get_namespace;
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
        leak(Il2Cpp::new(api, native::Library::current().unwrap()))
    }

    unsafe fn native_type_of(il2cpp_type: *const FakeType) -> Result<Type> {
        unsafe { il2cpp().native_type(il2cpp_type as Ptr) }
    }

    fn class(il2cpp_type: *const FakeType) -> Class {
        Class {
            il2cpp: il2cpp(),
            ptr: unsafe { (*il2cpp_type).class } as Ptr,
        }
    }

    fn method(
        is_instance: bool,
        parameters: &[*const FakeType],
        return_type: *const FakeType,
    ) -> Method {
        method_of(std::ptr::null(), is_instance, parameters, return_type)
    }

    fn method_of(
        declaring_type: *const FakeType,
        is_instance: bool,
        parameters: &[*const FakeType],
        return_type: *const FakeType,
    ) -> Method {
        Method {
            il2cpp: il2cpp(),
            ptr: (leak(FakeMethod {
                is_instance,
                parameters: parameters.to_vec(),
                declaring_type,
                return_type,
            }) as *const FakeMethod)
                .cast_mut()
                .cast(),
        }
    }

    fn vector3() -> *const FakeType {
        let float = primitive(element::R4);
        class_of(
            "Vector3",
            true,
            &[("x", 0, float), ("y", 4, float), ("z", 8, float)],
            12,
            4,
        )
    }

    #[test]
    fn a_value_type_is_laid_out_field_by_field() {
        let layout = class(vector3()).value_layout().unwrap();
        assert_eq!((layout.size, layout.alignment), (12, 4));
        let fields: Vec<_> = layout
            .fields
            .iter()
            .map(|field| {
                (
                    field.name.as_str(),
                    field.offset,
                    field.size,
                    &field.native_type,
                )
            })
            .collect();
        assert_eq!(
            fields,
            [
                ("x", 0, 4, &Type::F32),
                ("y", 4, 4, &Type::F32),
                ("z", 8, 4, &Type::F32)
            ]
        );
        assert!(matches!(layout.native_type, Type::Struct(_)));
        assert_eq!(layout.native_type.size(), 12);
    }

    #[test]
    fn nested_value_types_enums_and_references_take_their_own_types() {
        let color = enum_of("Color", element::U1);
        let ray = class_of(
            "Ray",
            true,
            &[
                ("origin", 0, vector3()),
                ("color", 12, color),
                ("owner", 16, primitive(element::OBJECT)),
                ("hits", 24, primitive(element::I4)),
            ],
            32,
            8,
        );
        let layout = class(ray).value_layout().unwrap();
        assert_eq!((layout.size, layout.alignment), (32, 8));
        let fields: Vec<_> = layout
            .fields
            .iter()
            .map(|field| (field.name.as_str(), field.offset, field.size))
            .collect();
        assert_eq!(
            fields,
            [
                ("origin", 0, 12),
                ("color", 12, 1),
                ("owner", 16, 8),
                ("hits", 24, 4)
            ]
        );
        assert_eq!(layout.fields[1].native_type, Type::U8);
        assert_eq!(layout.fields[2].native_type, Type::Pointer);
        assert_eq!(layout.native_type.size(), 32);

        // An enum is its underlying integer, with the one field that holds it.
        let layout = class(color).value_layout().unwrap();
        assert_eq!((layout.size, layout.native_type.clone()), (1, Type::U8));
        assert_eq!(layout.fields.len(), 1);
        assert_eq!(layout.fields[0].name, "value__");
    }

    #[test]
    fn a_class_that_is_not_a_value_type_has_no_value_layout() {
        let player = class_of(
            "Player",
            false,
            &[("health", 0, primitive(element::R4))],
            0,
            0,
        );
        let error = class(player).value_layout().unwrap_err();
        assert!(matches!(&error, Error::NoNativeLayout(name) if name == "Game.Player"));
        // As a parameter it is a pointer all the same.
        assert_eq!(unsafe { native_type_of(player) }.unwrap(), Type::Pointer);
    }

    #[test]
    fn a_signature_has_this_the_parameters_and_the_method_info() {
        let color = enum_of("Color", element::I4);
        let vector = vector3();
        // instance float Probe(int, ref Vector3, Vector3, Color, string, double)
        let probe = method(
            true,
            &[
                primitive(element::I4),
                by_reference(vector),
                vector,
                color,
                primitive(element::STRING),
                primitive(element::R8),
            ],
            primitive(element::R4),
        );
        let signature = probe.native_signature().unwrap();
        let vector_type = unsafe { native_type_of(vector) }.unwrap();
        assert_eq!(
            signature.args(),
            [
                Type::Pointer, // this
                Type::I32,
                Type::Pointer, // ref Vector3
                vector_type,
                Type::I32, // Color
                Type::Pointer,
                Type::F64,
                Type::Pointer, // MethodInfo*
            ]
        );
        assert_eq!(signature.ret(), &Type::F32);
        let (convention, flavor) = native_convention(hooking::RegisterConvention::host());
        assert_eq!(signature.conv(), convention);
        assert_eq!(native_abi_flavor(), flavor);

        // static void Probe()
        let signature = method(false, &[], primitive(element::VOID))
            .native_signature()
            .unwrap();
        assert_eq!(signature.args(), [Type::Pointer]);
        assert_eq!(signature.ret(), &Type::Void);
    }

    #[test]
    fn each_native_argument_has_its_name_type_and_kind() {
        let vector = vector3();
        let color = enum_of("Color", element::U1);
        let list = class_of("List", false, &[], 0, 0);
        let player = class_of("Player", false, &[], 0, 0);
        let parameters = [
            (primitive(element::BOOLEAN), NativeKind::Boolean),
            (primitive(element::CHAR), NativeKind::Integer),
            (primitive(element::I8), NativeKind::Integer),
            (primitive(element::I), NativeKind::Integer),
            (color, NativeKind::Integer),
            (primitive(element::R4), NativeKind::Float),
            (primitive(element::R8), NativeKind::Float),
            (primitive(element::PTR), NativeKind::Address),
            (primitive(element::FNPTR), NativeKind::Address),
            (by_reference(vector), NativeKind::Address),
            (
                by_reference(primitive(element::BOOLEAN)),
                NativeKind::Address,
            ),
            (by_reference(list), NativeKind::Address),
            (primitive(element::STRING), NativeKind::Object),
            (primitive(element::SZARRAY), NativeKind::Object),
            (list, NativeKind::Object),
            (vector, NativeKind::Struct),
        ];
        let types: Vec<_> = parameters.iter().map(|&(ty, _)| ty).collect();
        let probe = method_of(player, true, &types, primitive(element::VOID));
        let arguments = probe.native_arguments().unwrap();

        let kinds: Vec<_> = arguments.iter().map(|argument| argument.kind).collect();
        let expected: Vec<_> = std::iter::once(NativeKind::Object)
            .chain(parameters.iter().map(|&(_, kind)| kind))
            .collect();
        assert_eq!(kinds, expected);
        let names: Vec<_> = arguments[..4]
            .iter()
            .map(|argument| argument.name.as_str())
            .collect();
        assert_eq!(names, ["this", "first", "second", "later"]);

        // The types are the signature's, up to the trailing `MethodInfo*`.
        let signature = probe.native_signature().unwrap();
        let (method_info, passed) = signature.args().split_last().unwrap();
        assert_eq!(method_info, &Type::Pointer);
        let types: Vec<_> = arguments
            .into_iter()
            .map(|argument| argument.native_type)
            .collect();
        assert_eq!(types, passed);
    }

    #[test]
    fn this_of_a_value_type_is_an_address() {
        let length = method_of(vector3(), true, &[], primitive(element::R4));
        let arguments = length.native_arguments().unwrap();
        assert_eq!(arguments.len(), 1);
        assert_eq!(arguments[0].name, "this");
        assert_eq!(arguments[0].native_type, Type::Pointer);
        assert_eq!(arguments[0].kind, NativeKind::Address);

        let shared = method_of(vector3(), false, &[], primitive(element::R4));
        assert_eq!(shared.native_arguments().unwrap(), []);
    }

    #[test]
    fn a_native_return_has_its_type_and_kind() {
        let vector = vector3();
        for (return_type, kind) in [
            (primitive(element::VOID), NativeKind::Nothing),
            (primitive(element::BOOLEAN), NativeKind::Boolean),
            (enum_of("Color", element::I4), NativeKind::Integer),
            (primitive(element::R8), NativeKind::Float),
            (by_reference(vector), NativeKind::Address),
            (primitive(element::OBJECT), NativeKind::Object),
            (vector, NativeKind::Struct),
        ] {
            let probe = method(false, &[], return_type);
            let returned = probe.native_return().unwrap();
            assert_eq!(returned.kind, kind);
            assert_eq!(
                &returned.native_type,
                probe.native_signature().unwrap().ret(),
                "{kind:?}"
            );
        }
        let typed_reference = primitive(0x16);
        assert!(matches!(
            method(false, &[], typed_reference).native_return(),
            Err(Error::NoNativeLayout(name)) if name == "element 0x16"
        ));
        assert!(matches!(
            method(false, &[typed_reference], vector).native_arguments(),
            Err(Error::NoNativeLayout(_))
        ));
    }

    #[test]
    fn a_large_struct_return_is_through_a_hidden_pointer() {
        let double = primitive(element::R8);
        let matrix = class_of(
            "Matrix",
            true,
            &[("a", 0, double), ("b", 8, double), ("c", 16, double)],
            24,
            8,
        );
        let signature = method(true, &[], matrix).native_signature().unwrap();
        assert_eq!(signature.ret().size(), 24);
        let plan = CallPlan::new(&signature, native_abi_flavor());
        assert!(matches!(plan.ret, RetPlan::Indirect { .. }));

        let small = method(true, &[], vector3()).native_signature().unwrap();
        let plan = CallPlan::new(&small, native_abi_flavor());
        // Twelve bytes: in registers under System V, in memory under Win64.
        assert_eq!(matches!(plan.ret, RetPlan::Indirect { .. }), cfg!(windows));
    }

    #[test]
    fn a_type_with_no_layout_is_named() {
        // ELEMENT_TYPE_TYPEDBYREF
        let typed_reference = primitive(0x16);
        let error = method(
            false,
            &[primitive(element::I4), typed_reference],
            primitive(element::VOID),
        )
        .native_signature()
        .unwrap_err();
        assert!(matches!(&error, Error::NoNativeLayout(name) if name == "element 0x16"));
        assert!(matches!(
            unsafe { il2cpp().native_type(std::ptr::null_mut()) },
            Err(Error::NoNativeLayout(_))
        ));
    }
}
