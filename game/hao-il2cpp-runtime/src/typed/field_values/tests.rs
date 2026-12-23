//! Fields in memory of this process, and static ones kept as the runtime
//! keeps them.

use std::{cell::RefCell, ffi::c_void};

use native::{Struct, StructValue};

use super::*;
use crate::{
    typed::{element, fake_metadata::*},
    Api, Error,
};

/// How long a value of the field's type is, and whether the runtime takes
/// one by itself rather than its address.
fn size_and_by_itself(field: Ptr) -> (usize, bool) {
    let field_type = unsafe { &*(*(field as *const FakeField)).field_type };
    match field_type.element {
        element::PTR | element::FNPTR | element::OBJECT | element::STRING | element::CLASS => {
            (8, true)
        }
        element::VALUETYPE => (unsafe { (*field_type.class).value_size } as usize, false),
        element::BOOLEAN | element::I1 | element::U1 => (1, false),
        element::I2 | element::U2 | element::CHAR => (2, false),
        element::I4 | element::U4 | element::R4 => (4, false),
        element::I8 | element::U8 | element::R8 | element::I | element::U => (8, false),
        other => panic!("no static field of element {other:#x}"),
    }
}

thread_local! {
    /// The static field's storage, with bytes on either side that are not its.
    static STORAGE: RefCell<[u8; 40]> = const { RefCell::new([0xEE; 40]) };
    static TOLD: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
}

unsafe extern "C" fn static_get_value(field: Ptr, value: *mut c_void) {
    let (size, _) = size_and_by_itself(field);
    STORAGE.with_borrow(|storage| unsafe {
        std::ptr::copy_nonoverlapping(storage[8..].as_ptr(), value.cast(), size);
    });
}
unsafe extern "C" fn static_set_value(field: Ptr, value: *mut c_void) {
    let (size, by_itself) = size_and_by_itself(field);
    let source: *const u8 = if by_itself {
        (&raw const value).cast()
    } else {
        value.cast()
    };
    STORAGE.with_borrow_mut(|storage| unsafe {
        std::ptr::copy_nonoverlapping(source, storage[8..].as_mut_ptr(), size);
    });
}
unsafe extern "C" fn wbarrier_set_field(_object: Ptr, address: *mut Ptr, value: Ptr) {
    unsafe { address.write_unaligned(value) };
    TOLD.with_borrow_mut(|told| told.push(address as usize));
}

fn stand_in(api: &mut Api) {
    api.il2cpp_field_static_get_value = static_get_value;
    api.il2cpp_field_static_set_value = static_set_value;
    api.il2cpp_gc_wbarrier_set_field = Some(wbarrier_set_field);
}

fn field(is_static: bool, field_type: *const FakeType) -> Field {
    Field {
        il2cpp: il2cpp_with(stand_in),
        ptr: fake_field(c"target", 24, is_static, field_type) as Ptr,
    }
}

fn structure(field_type: *const FakeType, bytes: &[u8]) -> Value {
    let (Type::Struct(native_type), _) = field(true, field_type).value_type().unwrap() else {
        panic!("not a struct");
    };
    StructValue::new(native_type, bytes.to_vec())
        .unwrap()
        .into()
}

/// Every kind of field, with a value for it.
fn every_kind() -> Vec<(*const FakeType, Value, NativeKind)> {
    let byte = primitive(element::U1);
    let pair = class_of("Pair", true, &[("a", 0, byte), ("b", 1, byte)], 2, 1);
    let flags = class_of("Flags", true, &[("bits", 0, byte)], 1, 1);
    let address = 0x1122_3344_5566_7788usize as Ptr;
    vec![
        (
            primitive(element::BOOLEAN),
            Value::U8(1),
            NativeKind::Boolean,
        ),
        (primitive(element::I1), Value::I8(-2), NativeKind::Integer),
        (primitive(element::CHAR), Value::U16(9), NativeKind::Integer),
        (primitive(element::I4), Value::I32(-3), NativeKind::Integer),
        (primitive(element::I), Value::I64(-4), NativeKind::Integer),
        (primitive(element::R4), Value::F32(1.5), NativeKind::Float),
        (primitive(element::R8), Value::F64(2.5), NativeKind::Float),
        (
            primitive(element::PTR),
            Value::Ptr(address),
            NativeKind::Address,
        ),
        (
            primitive(element::FNPTR),
            Value::Ptr(address),
            NativeKind::Address,
        ),
        (
            primitive(element::STRING),
            Value::Ptr(address),
            NativeKind::Object,
        ),
        (
            enum_of("Small", element::U1),
            Value::U8(7),
            NativeKind::Integer,
        ),
        (flags, structure(flags, &[5]), NativeKind::Struct),
        (pair, structure(pair, &[5, 6]), NativeKind::Struct),
        (
            vector3(),
            structure(vector3(), &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]),
            NativeKind::Struct,
        ),
    ]
}

#[test]
fn a_field_of_an_object_is_read_and_written_in_its_own_bytes() {
    for (field_type, value, kind) in every_kind() {
        let target = field(false, field_type);
        assert_eq!(target.value_type().unwrap(), (value.ty(), kind));
        let mut memory = [0xEEEE_EEEE_EEEE_EEEEu64; 5];
        let object = Object(memory.as_mut_ptr().cast());
        unsafe { target.write_value(Some(object), &value) }.unwrap();
        assert_eq!(unsafe { target.read_value(Some(object)) }.unwrap(), value);
        let bytes: Vec<u8> = memory.iter().flat_map(|word| word.to_ne_bytes()).collect();
        let end = 24 + value.ty().size();
        assert!(bytes[..24].iter().all(|&byte| byte == 0xEE), "{value:?}");
        assert!(bytes[end..].iter().all(|&byte| byte == 0xEE), "{value:?}");
    }
}

#[test]
fn a_static_field_is_read_and_written_in_its_own_bytes() {
    for (field_type, value, _) in every_kind() {
        STORAGE.set([0xEE; 40]);
        let target = field(true, field_type);
        unsafe { target.write_value(None, &value) }.unwrap();
        assert_eq!(unsafe { target.read_value(None) }.unwrap(), value);
        let bytes = STORAGE.replace([0xEE; 40]);
        let end = 8 + value.ty().size();
        assert!(bytes[..8].iter().all(|&byte| byte == 0xEE), "{value:?}");
        assert!(bytes[end..].iter().all(|&byte| byte == 0xEE), "{value:?}");
    }
}

#[test]
fn a_value_of_another_type_or_size_is_refused() {
    let mut memory = [7u64; 5];
    let object = Object(memory.as_mut_ptr().cast());
    let two_floats = Struct::builder().fields([Type::F32, Type::F32]).build();
    let three_integers = Struct::builder().fields(vec![Type::I32; 3]).build();
    for (field_type, value) in [
        (primitive(element::I4), Value::I64(1)),
        (primitive(element::I4), Value::U32(1)),
        (primitive(element::I2), Value::I32(1)),
        (primitive(element::R4), Value::F64(1.0)),
        (primitive(element::OBJECT), Value::U64(1)),
        (primitive(element::I), Value::Ptr(std::ptr::null_mut())),
        (vector3(), Value::F32(1.0)),
        (vector3(), StructValue::zeroed(two_floats).into()),
        (vector3(), StructValue::zeroed(three_integers).into()),
        (primitive(element::I4), Value::Void),
    ] {
        for target in [field(false, field_type), field(true, field_type)] {
            let refused = unsafe { target.write_value(Some(object), &value) };
            assert!(matches!(refused, Err(Error::Value(_))), "{refused:?}");
        }
    }
    let integer = field(false, primitive(element::I4));
    for nowhere in [None, Some(Object::NULL)] {
        assert!(matches!(
            unsafe { integer.read_value(nowhere) },
            Err(Error::Value(_))
        ));
        assert!(matches!(
            unsafe { integer.write_value(nowhere, &Value::I32(1)) },
            Err(Error::Value(_))
        ));
    }
    assert_eq!(memory, [7; 5]);
}

/// A struct is known by what it holds, not by how its type was put together.
#[test]
fn a_struct_described_another_way_is_the_same_type() {
    let floats = Struct::builder().fields(vec![Type::F32; 3]).build();
    let mut position = StructValue::zeroed(floats);
    position.set_field(2, Value::F32(4.0)).unwrap();
    let mut memory = [0u64; 5];
    let object = Object(memory.as_mut_ptr().cast());
    let target = field(false, vector3());
    unsafe { target.write_value(Some(object), &position.into()) }.unwrap();
    assert_eq!(memory[4] as u32, 4.0f32.to_bits());
}

/// A buffer of a fixed size is a struct whose one field is its first
/// element: the rest is only in its size.
#[test]
fn bytes_no_field_describes_are_kept() {
    let buffer = class_of(
        "Buffer",
        true,
        &[("first", 0, primitive(element::U1))],
        16,
        1,
    );
    let bytes: Vec<u8> = (1..=16).collect();
    let mut memory = [0u8; 40];
    memory[24..].copy_from_slice(&bytes);
    let object = Object(memory.as_mut_ptr().cast());
    let target = field(false, buffer);
    let Value::Struct(read) = (unsafe { target.read_value(Some(object)) }).unwrap() else {
        panic!("not a struct");
    };
    assert_eq!(read.bytes(), bytes);
    memory[24..].fill(0);
    let object = Object(memory.as_mut_ptr().cast());
    unsafe { target.write_value(Some(object), &read.into()) }.unwrap();
    assert_eq!(memory[24..], bytes);
}

#[test]
fn the_collector_is_told_of_the_references_in_a_struct() {
    let entry = class_of(
        "Entry",
        true,
        &[
            ("key", 0, primitive(element::STRING)),
            ("count", 8, primitive(element::I4)),
        ],
        16,
        8,
    );
    let mut bytes = [0u8; 16];
    bytes[..8].copy_from_slice(&0x5550u64.to_ne_bytes());
    let mut memory = [0u64; 5];
    let base = memory.as_mut_ptr();
    let value = structure(entry, &bytes);
    unsafe { field(false, entry).write_value(Some(Object(base.cast())), &value) }.unwrap();
    assert_eq!(memory[3], 0x5550);
    assert_eq!(TOLD.take(), [base as usize + 24]);
}

/// Its value is five bytes long where C would make it eight.
#[test]
fn a_struct_packed_closer_than_its_c_type_has_no_layout() {
    let packed = class_of(
        "Packed",
        true,
        &[
            ("tag", 0, primitive(element::U1)),
            ("length", 1, primitive(element::I4)),
        ],
        5,
        1,
    );
    let mut memory = [7u64; 5];
    let object = Object(memory.as_mut_ptr().cast());
    let target = field(false, packed);
    assert!(matches!(
        target.value_type(),
        Err(Error::NoNativeLayout(name)) if name == "Packed"
    ));
    assert!(unsafe { target.read_value(Some(object)) }.is_err());
}
