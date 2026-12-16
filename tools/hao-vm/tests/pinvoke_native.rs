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
