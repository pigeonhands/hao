//! The runtime's invoke stands in with one that keeps what it was given and
//! gives back a result set beforehand.

use std::{
    cell::{Cell, RefCell},
    ffi::{c_char, CStr},
};

use native::Struct;

use super::*;
use crate::{
    typed::{element, fake_metadata::*},
    Api,
};

/// What `NUMBER.GetHashCode()` runs on, and how the invoke takes a value
/// type's `this`.
#[derive(Clone, Copy, PartialEq)]
enum Version {
    /// The box.
    Boxed,
    /// The address of the value.
    Address,
}

thread_local! {
    static VERSION: Cell<Version> = const { Cell::new(Version::Address) };
    /// The `this` of the last invoke.
    static THIS: Cell<usize> = const { Cell::new(0) };
    /// The bytes of each argument of the last invoke, read at the size of
    /// its type, or the argument itself for one that is no address of a value.
    static ARGUMENTS: RefCell<Vec<Vec<u8>>> = const { RefCell::new(Vec::new()) };
    static RESULT: Cell<Ptr> = const { Cell::new(std::ptr::null_mut()) };
    static HASH_CODE: Cell<Ptr> = const { Cell::new(std::ptr::null_mut()) };
    static INVOKES: Cell<usize> = const { Cell::new(0) };
}

/// Two words of header, then the value.
type Box32 = [u64; 6];

fn boxed(bytes: &[u8]) -> Object {
    let object: &'static mut Box32 = Box::leak(Box::new([0xC1A5_5000, 0, 0, 0, 0, 0]));
    unsafe {
        let value = object.as_mut_ptr().add(2).cast::<u8>();
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), value, bytes.len());
        Object(object.as_mut_ptr().cast())
    }
}

unsafe extern "C" fn unbox(object: Ptr) -> Ptr {
    object.wrapping_byte_add(16)
}

unsafe extern "C" fn runtime_invoke(
    method: Ptr,
    this: Ptr,
    arguments: *mut Ptr,
    _exception: *mut Ptr,
) -> Ptr {
    if method == HASH_CODE.get() {
        let value = match VERSION.get() {
            Version::Boxed => this.wrapping_byte_add(16),
            Version::Address => this,
        };
        return boxed(&unsafe { value.cast::<[u8; 4]>().read() }).0;
    }
    INVOKES.set(INVOKES.get() + 1);
    THIS.set(this as usize);
    let fake = unsafe { &*(method as *const FakeMethod) };
    let read = fake
        .parameters
        .iter()
        .enumerate()
        .map(|(index, &parameter)| {
            let argument = unsafe { *arguments.add(index) };
            let (parameter, native_type) =
                unsafe { (&*parameter, native_type_of(parameter).unwrap()) };
            let by_itself = parameter.by_reference || native_type == Type::Pointer;
            if by_itself {
                (argument as usize).to_ne_bytes().to_vec()
            } else {
                unsafe { std::slice::from_raw_parts(argument.cast::<u8>(), native_type.size()) }
                    .to_vec()
            }
        });
    ARGUMENTS.set(read.collect());
    RESULT.get()
}

unsafe extern "C" fn an_address() -> Ptr {
    std::ptr::NonNull::dangling().as_ptr()
}
unsafe extern "C" fn open_assembly(_domain: Ptr, _name: *const c_char) -> Ptr {
    unsafe { an_address() }
}
unsafe extern "C" fn assembly_image(assembly: Ptr) -> Ptr {
    assembly
}
unsafe extern "C" fn class_from_name(
    _image: Ptr,
    _namespace: *const c_char,
    name: *const c_char,
) -> Ptr {
    assert_eq!(unsafe { CStr::from_ptr(name) }, c"Int32");
    unsafe { an_address() }
}
unsafe extern "C" fn method_from_name(_class: Ptr, name: *const c_char, _count: i32) -> Ptr {
    assert_eq!(unsafe { CStr::from_ptr(name) }, c"GetHashCode");
    HASH_CODE.get()
}
unsafe extern "C" fn object_new(_class: Ptr) -> Ptr {
    boxed(&[]).0
}

fn stand_in(api: &mut Api) {
    api.il2cpp_runtime_invoke = runtime_invoke;
    api.il2cpp_object_unbox = unbox;
    api.il2cpp_object_new = object_new;
    api.il2cpp_domain_get = an_address;
    api.il2cpp_domain_assembly_open = open_assembly;
    api.il2cpp_assembly_get_image = assembly_image;
    api.il2cpp_class_from_name = class_from_name;
    api.il2cpp_class_get_method_from_name = method_from_name;
}

/// A static method, unless `declaring_type` is given.
fn method(
    declaring_type: Option<*const FakeType>,
    parameters: &[*const FakeType],
    return_type: *const FakeType,
) -> Method {
    let hash_code = method_of(std::ptr::null(), true, &[], primitive(element::I4));
    HASH_CODE.set(hash_code.ptr);
    Method {
        il2cpp: il2cpp_with(stand_in),
        ..method_of(
            declaring_type.unwrap_or(std::ptr::null()),
            declaring_type.is_some(),
            parameters,
            return_type,
        )
    }
}

fn floats(count: usize) -> StructValue {
    let floats = Struct::builder().fields(vec![Type::F32; count]).build();
    let mut value = StructValue::zeroed(floats);
    for index in 0..count {
        value
            .set_field(index, Value::F32(index as f32 + 0.5))
            .unwrap();
    }
    value
}

#[test]
fn every_argument_arrives_whole() {
    let byte = primitive(element::U1);
    let address = 0x7770 as Ptr;
    let probe = method(
        None,
        &[
            byte,
            vector3(),
            primitive(element::I8),
            primitive(element::STRING),
            by_reference(primitive(element::I4)),
            primitive(element::PTR),
            enum_of("Color", element::I2),
            vector3(),
        ],
        primitive(element::VOID),
    );
    let position = floats(3);
    let arguments: [InvokeValue; 8] = [
        Value::U8(9).into(),
        Value::from(position.clone()).into(),
        Value::I64(-7).into(),
        Object(address).into(),
        Value::Ptr(address).into(),
        Value::Ptr(address).into(),
        Value::I16(3).into(),
        Value::from(position.clone()).into(),
    ];
    let returned = unsafe { probe.invoke_values(None, &arguments) }.unwrap();
    assert_eq!(returned, InvokeValue::Native(Value::Void));
    assert_eq!(THIS.get(), 0);
    let address = (address as usize).to_ne_bytes().to_vec();
    assert_eq!(
        ARGUMENTS.take(),
        [
            vec![9],
            position.bytes().to_vec(),
            (-7i64).to_ne_bytes().to_vec(),
            address.clone(),
            address.clone(),
            address,
            3i16.to_ne_bytes().to_vec(),
            position.bytes().to_vec(),
        ]
    );
}

/// Storage that grew after an address in it was taken would leave it behind.
#[test]
fn many_arguments_each_arrive_as_themselves() {
    let probe = method(
        None,
        &[primitive(element::I8); 40],
        primitive(element::VOID),
    );
    let arguments: Vec<InvokeValue> = (0..40).map(|n| Value::I64(n * 3).into()).collect();
    unsafe { probe.invoke_values(None, &arguments) }.unwrap();
    let expected: Vec<_> = (0..40i64).map(|n| (n * 3).to_ne_bytes().to_vec()).collect();
    assert_eq!(ARGUMENTS.take(), expected);
}

#[test]
fn a_result_has_the_type_the_method_returns() {
    let result_of = |return_type, result: Object| {
        RESULT.set(result.0);
        unsafe { method(None, &[], return_type).invoke_values(None, &[]) }
    };
    let position = floats(3);
    for (return_type, bytes, expected) in [
        (primitive(element::BOOLEAN), &[1u8][..], Value::U8(1)),
        (
            primitive(element::I2),
            &(-2i16).to_ne_bytes(),
            Value::I16(-2),
        ),
        (enum_of("Color", element::U1), &[4], Value::U8(4)),
        (
            primitive(element::R8),
            &1.25f64.to_ne_bytes(),
            Value::F64(1.25),
        ),
    ] {
        let result = result_of(return_type, boxed(bytes)).unwrap();
        assert_eq!(result, InvokeValue::Native(expected));
    }
    let Ok(InvokeValue::Native(Value::Struct(returned))) =
        result_of(vector3(), boxed(position.bytes()))
    else {
        panic!("not a struct");
    };
    assert_eq!(returned.bytes(), position.bytes());

    let object = Object(0x5550 as Ptr);
    for object in [object, Object::NULL] {
        let result = result_of(primitive(element::OBJECT), object).unwrap();
        assert_eq!(result, InvokeValue::Object(object));
        // A pointer is not in a box: reading behind it would be wrong.
        let result = result_of(primitive(element::PTR), object).unwrap();
        assert_eq!(result, InvokeValue::Native(Value::Ptr(object.0)));
    }
    assert!(result_of(primitive(element::I4), Object::NULL).is_err());
}

#[test]
fn a_nullable_result_is_put_together_from_its_value() {
    let nullable = class_of(
        "Nullable`1",
        true,
        &[
            ("hasValue", 0, primitive(element::BOOLEAN)),
            ("value", 8, primitive(element::I8)),
        ],
        16,
        8,
    );
    unsafe { (*(*nullable).class.cast_mut()).namespace = c"System" };
    let bytes_of = |result: Object| {
        RESULT.set(result.0);
        let returned = unsafe { method(None, &[], nullable).invoke_values(None, &[]) };
        let Ok(InvokeValue::Native(Value::Struct(value))) = returned else {
            panic!("{returned:?}");
        };
        value.bytes().to_vec()
    };
    assert_eq!(bytes_of(Object::NULL), [0; 16]);
    let some = bytes_of(boxed(&77i64.to_ne_bytes()));
    assert_eq!(some[0], 1);
    assert_eq!(some[8..], 77i64.to_ne_bytes());
}

#[test]
fn a_value_type_gets_its_this_as_the_runtime_takes_it() {
    let this = boxed(&[1; 12]);
    let address = this.0 as usize;
    for (version, expected) in [(Version::Boxed, address), (Version::Address, address + 16)] {
        VERSION.set(version);
        let length = method(Some(vector3()), &[], primitive(element::VOID));
        unsafe { length.invoke_values(Some(this), &[]) }.unwrap();
        assert_eq!(THIS.get(), expected);
        // A class's method gets the object in every version.
        let player = class_of("Player", false, &[], 0, 0);
        let heal = method(Some(player), &[], primitive(element::VOID));
        unsafe { heal.invoke_values(Some(this), &[]) }.unwrap();
        assert_eq!(THIS.get(), address);
    }
}

#[test]
fn a_method_does_not_run_with_values_it_does_not_take() {
    INVOKES.set(0);
    let two_floats = Value::from(floats(2));
    let object = Object(0x5550 as Ptr);
    for (parameter, value) in [
        (primitive(element::I4), InvokeValue::from(Value::I64(1))),
        (primitive(element::R4), Value::F64(1.0).into()),
        (primitive(element::I4), object.into()),
        (primitive(element::PTR), object.into()),
        (primitive(element::OBJECT), Value::Ptr(object.0).into()),
        (vector3(), two_floats.into()),
        (by_reference(primitive(element::I4)), Value::I32(1).into()),
    ] {
        let probe = method(None, &[parameter], primitive(element::VOID));
        let refused = unsafe { probe.invoke_values(None, &[value]) };
        assert!(matches!(refused, Err(Error::Value(_))), "{refused:?}");
    }
    let probe = method(None, &[primitive(element::I4)], primitive(element::VOID));
    assert!(matches!(
        unsafe { probe.invoke_values(None, &[]) },
        Err(Error::Signature(_))
    ));
    let by_reference = method(None, &[], by_reference(primitive(element::I4)));
    assert!(matches!(
        unsafe { by_reference.invoke_values(None, &[]) },
        Err(Error::Signature(_))
    ));
    let player = class_of("Player", false, &[], 0, 0);
    let heal = method(Some(player), &[], primitive(element::VOID));
    for nobody in [None, Some(Object::NULL)] {
        assert!(matches!(
            unsafe { heal.invoke_values(nobody, &[]) },
            Err(Error::Value(_))
        ));
    }
    assert_eq!(INVOKES.get(), 0);
}
