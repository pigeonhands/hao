//! Values at types known only at run time, in a real game's Il2Cpp runtime
//! (without Unity). Set `HAO_IL2CPP_GAME` to the game folder. Skipped
//! otherwise.
//!
//! Everything is in one test because a process can only start Il2Cpp once.

#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use hao_il2cpp_runtime::{Class, Error, Il2Cpp, InvokeValue, NativeKind, Object};
use native::{StructValue, Type, Value};

#[test]
fn values_of_any_type() {
    let Some(game) = std::env::var_os("HAO_IL2CPP_GAME").map(std::path::PathBuf::from) else {
        eprintln!("skipping: set HAO_IL2CPP_GAME to an Il2Cpp game folder");
        return;
    };
    let data_dir = std::fs::read_dir(&game)
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.path().join("il2cpp_data")))
        .find(|p| p.join("Metadata/global-metadata.dat").exists())
        .unwrap();
    let il2cpp = Il2Cpp::load(hao_il2cpp_runtime::find_game_assembly(&game).unwrap()).unwrap();
    il2cpp.init_standalone(&data_dir).unwrap();

    fields(il2cpp);
    calls(il2cpp);
}

/// A class of the core library's `System`.
fn system(il2cpp: &'static Il2Cpp, name: &str) -> Class {
    il2cpp.class("mscorlib", "System", name).unwrap()
}

/// A struct value of the type of `class`.
fn structure(class: Class, bytes: &[u8]) -> Value {
    let Type::Struct(native_type) = class.value_layout().unwrap().native_type else {
        panic!("{} is not a struct", class.name());
    };
    StructValue::new(native_type, bytes.to_vec())
        .unwrap()
        .into()
}

fn fields(il2cpp: &'static Il2Cpp) {
    // Instance fields: a number, an object and a struct.
    let exception = system(il2cpp, "Exception").new_object();
    let hresult = system(il2cpp, "Exception").field("_HResult").unwrap();
    unsafe { hresult.write_value(Some(exception), &Value::I32(-5)) }.unwrap();
    assert_eq!(
        unsafe { hresult.read_value(Some(exception)) }.unwrap(),
        Value::I32(-5)
    );
    let message = system(il2cpp, "Exception").field("_message").unwrap();
    assert_eq!(
        message.value_type().unwrap(),
        (Type::Pointer, NativeKind::Object)
    );
    let text = il2cpp.string("on fire").unwrap().as_object();
    unsafe { message.write_value(Some(exception), &Value::Ptr(text.as_ptr())) }.unwrap();
    assert_eq!(unsafe { message.read::<Object>(exception) }, text);

    let zone = system(il2cpp, "TimeZoneInfo");
    let offset = zone.field("_baseUtcOffset").unwrap();
    let hour = structure(system(il2cpp, "TimeSpan"), &36_000_000_000i64.to_ne_bytes());
    let auckland = zone.new_object();
    unsafe { offset.write_value(Some(auckland), &hour) }.unwrap();
    assert_eq!(unsafe { offset.read_value(Some(auckland)) }.unwrap(), hour);

    // Static fields: a struct, an object and a constant.
    let latest = zone.field("s_maxDateOnly").unwrap();
    let before = unsafe { latest.read_value(None) }.unwrap();
    let date = structure(system(il2cpp, "DateTime"), &7u64.to_ne_bytes());
    unsafe { latest.write_value(None, &date) }.unwrap();
    assert_eq!(unsafe { latest.read_value(None) }.unwrap(), date);
    unsafe { latest.write_value(None, &before) }.unwrap();
    let empty = system(il2cpp, "String").field("Empty").unwrap();
    let before = unsafe { empty.read_value(None) }.unwrap();
    unsafe { empty.write_value(None, &Value::Ptr(text.as_ptr())) }.unwrap();
    let stored: Object = unsafe { empty.read_static() };
    unsafe { empty.write_value(None, &before) }.unwrap();
    assert_eq!(stored, text);
    let constant = system(il2cpp, "DateTime").field("TicksPerSecond").unwrap();
    assert_eq!(
        unsafe { constant.read_value(None) }.unwrap(),
        Value::I64(10_000_000)
    );
    assert!(matches!(
        unsafe { constant.write_value(None, &Value::I64(1)) },
        Err(Error::Value(_))
    ));

    // A static pointer is stored itself, not its address.
    let table = il2cpp
        .class(
            "mscorlib",
            "Mono.Globalization.Unicode",
            "MSCompatUnicodeTable",
        )
        .and_then(|table| table.field("ignorableFlags"));
    if let Ok(pointer) = table {
        assert_eq!(
            pointer.value_type().unwrap(),
            (Type::Pointer, NativeKind::Address)
        );
        let before = unsafe { pointer.read_value(None) }.unwrap();
        let address = Value::Ptr(0x1234_5678 as *mut _);
        unsafe { pointer.write_value(None, &address) }.unwrap();
        let stored = unsafe { pointer.read_value(None) }.unwrap();
        unsafe { pointer.write_value(None, &before) }.unwrap();
        assert_eq!(stored, address);
    }
}

fn calls(il2cpp: &'static Il2Cpp) {
    let native = |result: hao_il2cpp_runtime::Result<InvokeValue>| match result.unwrap() {
        InvokeValue::Native(value) => value,
        InvokeValue::Object(object) => panic!("an object: {object:?}"),
    };

    // Structs of 16 bytes in and out: 2 + 40 as decimals, whose low 32 bits
    // of the number follow the flags and the high bits.
    let decimal = system(il2cpp, "Decimal");
    let to_decimal = system(il2cpp, "Convert")
        .methods()
        .find(|m| m.signature() == "static System.Decimal ToDecimal(System.Int32)")
        .unwrap();
    let to_int32 = system(il2cpp, "Convert")
        .methods()
        .find(|m| m.signature() == "static System.Int32 ToInt32(System.Decimal)")
        .unwrap();
    let as_decimal = |number: i32| {
        native(unsafe { to_decimal.invoke_values(None, &[Value::I32(number).into()]) })
    };
    let add = decimal.method("Add", 2).unwrap();
    let sum =
        native(unsafe { add.invoke_values(None, &[as_decimal(2).into(), as_decimal(40).into()]) });
    assert_eq!(sum.ty().size(), 16);
    let sum = native(unsafe { to_int32.invoke_values(None, &[sum.into()]) });
    assert_eq!(sum, Value::I32(42));

    // An object and a variable the method fills in.
    let int32 = system(il2cpp, "Int32");
    let try_parse = int32
        .methods()
        .find(|m| m.signature() == "static System.Boolean TryParse(System.String, System.Int32&)")
        .unwrap();
    let mut parsed = 0i32;
    let arguments = [
        il2cpp.string("1234").unwrap().as_object().into(),
        Value::from(&raw mut parsed).into(),
    ];
    let succeeded = native(unsafe { try_parse.invoke_values(None, &arguments) });
    assert_eq!((succeeded, parsed), (Value::U8(1), 1234));

    // A pointer.
    let text: Vec<u16> = "five!\0".encode_utf16().collect();
    if let Ok(length) = system(il2cpp, "String").method("wcslen", 1) {
        let length =
            native(unsafe { length.invoke_values(None, &[Value::from(text.as_ptr()).into()]) });
        assert_eq!(length, Value::I32(5));
    }

    // Methods of a value type, on a value in its box.
    let boxed = int32.new_object();
    unsafe { hao_il2cpp_runtime::write_field(boxed, 2 * size_of::<usize>(), -31i32) };
    let to_string = int32.method("ToString", 0).unwrap();
    let text = unsafe { to_string.invoke_values(Some(boxed), &[]) }.unwrap();
    let InvokeValue::Object(text) = text else {
        panic!("{text:?}");
    };
    assert_eq!(unsafe { il2cpp.read_string(text) }.as_deref(), Some("-31"));
    // One that returns a pointer.
    let handle = system(il2cpp, "IntPtr").new_object();
    unsafe { hao_il2cpp_runtime::write_field(handle, 2 * size_of::<usize>(), 0x1234_5670usize) };
    let to_pointer = system(il2cpp, "IntPtr").method("ToPointer", 0);
    if let Ok(to_pointer) = to_pointer {
        let pointer = native(unsafe { to_pointer.invoke_values(Some(handle), &[]) });
        assert_eq!(pointer, Value::Ptr(0x1234_5670 as *mut _));
    }

    // An exception comes back as an error.
    let parse = int32.method("Parse", 1).unwrap();
    let word = il2cpp.string("a word").unwrap().as_object();
    assert!(matches!(
        unsafe { parse.invoke_values(None, &[word.into()]) },
        Err(Error::Exception(_))
    ));

    // Nullable structs in and out.
    let math = il2cpp.class("Newtonsoft.Json", "Newtonsoft.Json.Utilities", "MathUtils");
    if let Ok(min) = math.and_then(|math| math.method("Min", 2)) {
        let nullable = |number: Option<i32>| {
            let Type::Struct(native_type) = min.native_return().unwrap().native_type else {
                panic!("a Nullable<int> is a struct");
            };
            let mut value = StructValue::zeroed(native_type);
            if let Some(number) = number {
                value.set_field(0, Value::U8(1)).unwrap();
                value.set_field(1, Value::I32(number)).unwrap();
            }
            Value::from(value)
        };
        for (left, right, least) in [
            (Some(5), Some(3), Some(3)),
            (Some(5), None, Some(5)),
            (None, None, None),
        ] {
            let arguments = [nullable(left).into(), nullable(right).into()];
            let result = native(unsafe { min.invoke_values(None, &arguments) });
            assert_eq!(result, nullable(least));
        }
    }
}
