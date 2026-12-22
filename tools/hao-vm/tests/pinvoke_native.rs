//! Marshalling an `ExternCall` into the `native` crate (the `native` feature).
#![cfg(feature = "native")]

use hao::dotnet::signature::{MethodSig, TypeSig};
use hao_vm::pinvoke_native::{native_type_of, value_from_native, MarshalError};
use hao_vm::value::FloatWidth;
use hao_vm::{ExternCall, Value};
use native::{Type as NativeType, Value as NativeValue};

#[test]
fn signature_maps_dotnet_types_to_c_types() {
    assert_eq!(native_type_of(&TypeSig::INT32).unwrap(), NativeType::I32);
    assert_eq!(native_type_of(&TypeSig::INT64).unwrap(), NativeType::I64);
    assert_eq!(native_type_of(&TypeSig::FLOAT32).unwrap(), NativeType::F32);
    assert_eq!(native_type_of(&TypeSig::FLOAT64).unwrap(), NativeType::F64);
    assert_eq!(native_type_of(&TypeSig::BOOL).unwrap(), NativeType::U8);
    assert_eq!(native_type_of(&TypeSig::CHAR).unwrap(), NativeType::U16);
    assert_eq!(native_type_of(&TypeSig::BYTE).unwrap(), NativeType::U8);
    // string / object / arrays / pointers all cross the boundary as a pointer.
    assert_eq!(
        native_type_of(&TypeSig::STRING).unwrap(),
        NativeType::Pointer
    );
    assert_eq!(
        native_type_of(&TypeSig::NATIVE_INT).unwrap(),
        NativeType::isize()
    );
    // A by-value struct has no scalar/pointer marshalling.
    assert!(matches!(
        native_type_of(&TypeSig::SzArray(Box::new(TypeSig::INT32))).unwrap(),
        NativeType::Pointer
    ));
}

#[test]
fn marshals_an_extern_call_to_signature_and_args() {
    // long Scale(int a, long b, double c)
    let sig = MethodSig::new_static(
        TypeSig::INT64,
        vec![TypeSig::INT32, TypeSig::INT64, TypeSig::FLOAT64],
    );
    let args = [
        Value::I32(7),
        Value::I64(1_000_000_000_000),
        Value::F64(1.5, FloatWidth::R8),
    ];
    let call = ExternCall {
        library: "mathlib.dll",
        entry_point: "Scale",
        signature: &sig,
        args: &args,
    };

    let native_sig = call.native_signature().unwrap();
    assert_eq!(
        native_sig.args(),
        [NativeType::I32, NativeType::I64, NativeType::F64]
    );
    assert_eq!(*native_sig.ret(), NativeType::I64);

    let native_args = call.native_args().unwrap();
    assert_eq!(
        native_args,
        [
            NativeValue::I32(7),
            NativeValue::I64(1_000_000_000_000),
            NativeValue::F64(1.5),
        ]
    );
}

#[test]
fn arg_values_convert_to_the_parameter_type() {
    // A VM `I32` (hao's catch-all for bool/char/i1..i4) becomes the exact native
    // type the parameter declares — here a `byte` and a `bool`.
    let sig = MethodSig::new_static(TypeSig::VOID, vec![TypeSig::BYTE, TypeSig::BOOL]);
    let args = [Value::I32(255), Value::I32(1)];
    let call = ExternCall {
        library: "x",
        entry_point: "f",
        signature: &sig,
        args: &args,
    };
    assert_eq!(
        call.native_args().unwrap(),
        [NativeValue::U8(255), NativeValue::U8(1)]
    );
}

#[test]
fn unmarshallable_argument_errors() {
    // An Unknown argument can't be marshalled.
    let sig = MethodSig::new_static(TypeSig::VOID, vec![TypeSig::INT32]);
    let args = [Value::Unknown];
    let call = ExternCall {
        library: "x",
        entry_point: "f",
        signature: &sig,
        args: &args,
    };
    assert!(matches!(
        call.native_args(),
        Err(MarshalError::UnsupportedValue { .. })
    ));

    // A mismatched argument count errors too.
    let two = [Value::I32(1), Value::I32(2)];
    let call2 = ExternCall { args: &two, ..call };
    assert!(matches!(
        call2.native_args(),
        Err(MarshalError::ArgCount {
            expected: 1,
            got: 2
        })
    ));
}

#[test]
fn return_values_marshal_back_to_vm_values() {
    assert_eq!(
        value_from_native(&NativeValue::I32(42)).unwrap(),
        Value::I32(42)
    );
    assert_eq!(
        value_from_native(&NativeValue::U32(42)).unwrap(),
        Value::I32(42)
    );
    assert_eq!(
        value_from_native(&NativeValue::I64(9_000_000_000)).unwrap(),
        Value::I64(9_000_000_000)
    );
    // A float comes back tagged with its width so it round-trips to ldc.r4/r8.
    assert_eq!(
        value_from_native(&NativeValue::F32(1.5)).unwrap(),
        Value::F64(1.5, FloatWidth::R4)
    );
    // A void return is Null; a pointer return is its raw address as an IntPtr.
    assert_eq!(value_from_native(&NativeValue::Void).unwrap(), Value::Null);
    assert_eq!(
        value_from_native(&NativeValue::Ptr(0x1000 as *mut std::ffi::c_void)).unwrap(),
        Value::I64(0x1000)
    );
}

// The one-call path: marshal -> load -> bind -> call -> marshal the return, end to
// end, against libc's `int abs(int)` (a leaf pure function, safe to really call).
#[test]
#[cfg(all(target_os = "linux", any(target_arch = "x86", target_arch = "x86_64")))]
fn call_native_runs_a_libc_function() {
    let sig = MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]);
    let args = [Value::I32(-5)];
    let call = ExternCall {
        library: "libc.so.6",
        entry_point: "abs",
        signature: &sig,
        args: &args,
    };
    // SAFETY: `abs` has exactly this signature and no side effects.
    let got = unsafe { call.call_native() }.expect("call libc abs");
    assert_eq!(got, Value::I32(5));
}

/// The native values `args` marshal to for parameters of `params`' types.
fn marshalled(params: Vec<TypeSig>, args: &[Value]) -> Result<Vec<NativeValue>, MarshalError> {
    let sig = MethodSig::new_static(TypeSig::VOID, params);
    let call = ExternCall {
        library: "x",
        entry_point: "f",
        signature: &sig,
        args,
    };
    call.native_args()
}

#[test]
fn an_integer_argument_takes_its_parameters_width_and_sign() {
    // All ones is -1 in a signed parameter and the largest value in an
    // unsigned one; the VM holds it as an `I32` up to 32 bits, an `I64` beyond.
    let narrow = Value::I32(-1);
    let wide = Value::I64(-1);
    for (param, arg, expected) in [
        (TypeSig::SBYTE, &narrow, NativeValue::I8(-1)),
        (TypeSig::BYTE, &narrow, NativeValue::U8(u8::MAX)),
        (TypeSig::BOOL, &Value::I32(1), NativeValue::U8(1)),
        (TypeSig::INT16, &narrow, NativeValue::I16(-1)),
        (TypeSig::UINT16, &narrow, NativeValue::U16(u16::MAX)),
        (TypeSig::CHAR, &Value::I32(0xFFFE), NativeValue::U16(0xFFFE)),
        (TypeSig::INT32, &narrow, NativeValue::I32(-1)),
        (TypeSig::UINT32, &narrow, NativeValue::U32(u32::MAX)),
        (TypeSig::INT64, &wide, NativeValue::I64(-1)),
        (TypeSig::UINT64, &wide, NativeValue::U64(u64::MAX)),
    ] {
        let got = marshalled(vec![param.clone()], std::slice::from_ref(arg)).unwrap();
        assert_eq!(got, [expected], "{param:?}");
    }

    // A `ulong` above `long.MaxValue` keeps its bits.
    let above = (i64::MAX as u64) + 2;
    let got = marshalled(vec![TypeSig::UINT64], &[Value::I64(above as i64)]).unwrap();
    assert_eq!(got, [NativeValue::U64(above)]);

    // An `int` widens to a native integer by its sign, as in IL.
    let got = marshalled(vec![TypeSig::NATIVE_INT], &[Value::I32(-2)]).unwrap();
    assert_eq!(got[0].as_i64(), Some(-2));
    assert_eq!(got[0].ty(), NativeType::isize());
    let got = marshalled(vec![TypeSig::NATIVE_UINT], &[Value::I64(7)]).unwrap();
    assert_eq!(
        (got[0].as_i64(), got[0].ty()),
        (Some(7), NativeType::usize())
    );

    // A pointer parameter takes an address, or null.
    let pointer = || vec![TypeSig::Ptr(Box::new(TypeSig::VOID))];
    let got = marshalled(pointer(), &[Value::I64(0x1000)]).unwrap();
    assert_eq!(got, [NativeValue::Ptr(0x1000 as *mut std::ffi::c_void)]);
    let got = marshalled(pointer(), &[Value::Null]).unwrap();
    assert_eq!(got, [NativeValue::Ptr(std::ptr::null_mut())]);
}

#[test]
fn a_float_argument_takes_its_parameters_width() {
    let third = 1.0f32 / 3.0;
    let args = [
        Value::F64(f64::from(third), FloatWidth::R4),
        Value::F64(1.0 / 3.0, FloatWidth::R8),
    ];
    let got = marshalled(vec![TypeSig::FLOAT32, TypeSig::FLOAT64], &args).unwrap();
    assert_eq!(got, [NativeValue::F32(third), NativeValue::F64(1.0 / 3.0)]);
    // A `double` on the stack narrows to a `float` parameter.
    let got = marshalled(
        vec![TypeSig::FLOAT32],
        &[Value::F64(1.0 / 3.0, FloatWidth::R8)],
    );
    assert_eq!(got.unwrap(), [NativeValue::F32(third)]);

    // Neither kind of number stands in for the other.
    for (param, arg) in [
        (TypeSig::FLOAT32, Value::I32(1)),
        (TypeSig::FLOAT64, Value::I64(1)),
        (TypeSig::FLOAT64, Value::Null),
        (TypeSig::INT32, Value::F64(1.0, FloatWidth::R8)),
        (TypeSig::UINT64, Value::F64(1.0, FloatWidth::R4)),
    ] {
        let refused = marshalled(vec![param.clone()], std::slice::from_ref(&arg));
        assert!(
            matches!(refused, Err(MarshalError::UnsupportedValue { .. })),
            "{param:?} from {arg:?}"
        );
    }
}

#[test]
fn a_returned_integer_widens_by_its_sign() {
    for (returned, expected) in [
        (NativeValue::I8(-1), Value::I32(-1)),
        (NativeValue::I8(i8::MIN), Value::I32(-128)),
        (NativeValue::U8(u8::MAX), Value::I32(255)),
        (NativeValue::I16(-1), Value::I32(-1)),
        (NativeValue::U16(u16::MAX), Value::I32(65535)),
        (NativeValue::I32(i32::MIN), Value::I32(i32::MIN)),
        // A `uint` above `int.MaxValue` keeps its bits in the VM's 32-bit slot.
        (NativeValue::U32(u32::MAX), Value::I32(-1)),
        (NativeValue::U32(0x8000_0001), Value::I32(i32::MIN + 1)),
        (NativeValue::I64(i64::MIN), Value::I64(i64::MIN)),
        (NativeValue::I64(-1), Value::I64(-1)),
        // And a `ulong` above `long.MaxValue` its bits in the 64-bit one.
        (NativeValue::U64(u64::MAX), Value::I64(-1)),
        (NativeValue::U64(i64::MAX as u64 + 1), Value::I64(i64::MIN)),
        (NativeValue::U64(7), Value::I64(7)),
    ] {
        assert_eq!(
            value_from_native(&returned).unwrap(),
            expected,
            "{returned:?}"
        );
    }
}

#[test]
fn a_returned_float_keeps_its_width() {
    let third = 1.0f32 / 3.0;
    assert_eq!(
        value_from_native(&NativeValue::F32(third)).unwrap(),
        Value::F64(f64::from(third), FloatWidth::R4)
    );
    assert_eq!(
        value_from_native(&NativeValue::F64(1.0 / 3.0)).unwrap(),
        Value::F64(1.0 / 3.0, FloatWidth::R8)
    );
    assert_eq!(
        value_from_native(&NativeValue::F32(f32::NEG_INFINITY)).unwrap(),
        Value::F64(f64::NEG_INFINITY, FloatWidth::R4)
    );
}

#[test]
fn a_returned_struct_is_reported_not_read_as_a_number() {
    let pair = native::Struct::builder()
        .fields([NativeType::I32, NativeType::I32])
        .build();
    let returned = NativeValue::Struct(native::StructValue::zeroed(pair));
    assert!(matches!(
        value_from_native(&returned),
        Err(MarshalError::UnsupportedType(_))
    ));
}
