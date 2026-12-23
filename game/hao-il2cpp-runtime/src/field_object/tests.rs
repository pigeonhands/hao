//! The runtime stands in with functions that keep a static field's value and
//! count what the collector is told.

use std::{
    cell::Cell,
    ffi::{c_char, c_void},
};

use crate::{
    typed::{element, fake_metadata::*},
    Api, Error, Field, Object, Ptr,
};

thread_local! {
    /// The static reference field's storage.
    static STATIC_FIELD: Cell<usize> = const { Cell::new(0) };
    /// The object and address of the last store the collector was told of.
    static TOLD: Cell<Option<(usize, usize)>> = const { Cell::new(None) };
}

/// The runtime's rule for a reference type: `value` is the object.
unsafe extern "C" fn static_set_value(_field: Ptr, value: *mut c_void) {
    STATIC_FIELD.set(value as usize);
}
unsafe extern "C" fn wbarrier_set_field(object: Ptr, address: *mut Ptr, value: Ptr) {
    unsafe { address.write_unaligned(value) };
    TOLD.set(Some((object as usize, address as usize)));
}
unsafe extern "C" fn literal_flags(_field: Ptr) -> i32 {
    0x0050
}

fn with_barrier(api: &mut Api) {
    api.il2cpp_field_static_set_value = static_set_value;
    api.il2cpp_gc_wbarrier_set_field = Some(wbarrier_set_field);
}

fn field(is_static: bool, field_type: *const FakeType, stub: impl FnOnce(&mut Api)) -> Field {
    Field {
        il2cpp: il2cpp_with(stub),
        ptr: fake_field(c"target", 24, is_static, field_type) as Ptr,
    }
}

/// An object of a header and two words, of which the second is the field.
struct Memory([usize; 4]);

impl Memory {
    fn object(&mut self) -> Object {
        Object(self.0.as_mut_ptr().cast())
    }
}

const VALUE: Object = Object(0x5550 as Ptr);

#[test]
fn an_object_in_a_static_field_is_the_object_itself() {
    let target = field(true, primitive(element::OBJECT), with_barrier);
    unsafe { target.write_object(None, VALUE) }.unwrap();
    assert_eq!(STATIC_FIELD.get(), VALUE.0 as usize);
    // The object a static field is reached through does not matter.
    unsafe { target.write_object(Some(Object::NULL), Object::NULL) }.unwrap();
    assert_eq!(STATIC_FIELD.get(), 0);
}

#[test]
fn the_collector_is_told_of_an_object_in_an_instance_field() {
    let list = class_of("List", false, &[], 0, 0);
    for reference in [
        primitive(element::STRING),
        primitive(element::SZARRAY),
        list,
    ] {
        TOLD.set(None);
        let target = field(false, reference, with_barrier);
        let mut memory = Memory([1, 2, 3, 4]);
        let object = memory.object();
        unsafe { target.write_object(Some(object), VALUE) }.unwrap();
        assert_eq!(memory.0, [1, 2, 3, VALUE.0 as usize]);
        let base = object.0 as usize;
        assert_eq!(TOLD.get(), Some((base, base + 24)));
    }
}

#[test]
fn an_object_is_stored_in_a_runtime_with_no_barrier() {
    let target = field(false, primitive(element::OBJECT), |_| {});
    let mut memory = Memory([1, 2, 3, 4]);
    unsafe { target.write_object(Some(memory.object()), VALUE) }.unwrap();
    assert_eq!(memory.0, [1, 2, 3, VALUE.0 as usize]);
}

#[test]
fn a_field_an_object_does_not_fit_is_left_alone() {
    let mut memory = Memory([1, 2, 3, 4]);
    let object = memory.object();
    let refused = |target: Field, object| {
        let refused = unsafe { target.write_object(object, VALUE) };
        assert!(matches!(refused, Err(Error::Value(_))), "{refused:?}");
    };
    for not_an_object in [
        primitive(element::I8),
        primitive(element::PTR),
        vector3(),
        enum_of("Color", element::I4),
    ] {
        refused(field(false, not_an_object, with_barrier), Some(object));
        refused(field(true, not_an_object, with_barrier), None);
    }
    let reference = primitive(element::OBJECT);
    refused(field(false, reference, with_barrier), None);
    refused(field(false, reference, with_barrier), Some(Object::NULL));
    let constant = field(true, reference, |api| {
        with_barrier(api);
        api.il2cpp_field_get_flags = literal_flags;
    });
    refused(constant, None);
    assert_eq!(memory.0, [1, 2, 3, 4]);
}

#[test]
fn the_error_names_the_field_and_its_type() {
    unsafe extern "C" fn type_get_name(_type: Ptr) -> *mut c_char {
        c"System.Int64".to_owned().into_raw()
    }
    let number = field(true, primitive(element::I8), |api| {
        api.il2cpp_type_get_name = type_get_name;
    });
    let error = unsafe { number.write_object(None, VALUE) }.unwrap_err();
    assert_eq!(
        error.to_string(),
        "wrong value, field `target` is a System.Int64, not an object"
    );
}
