//! Values at types known only at run time, in a real game's Il2Cpp runtime
//! (without Unity). Set `HAO_IL2CPP_GAME` to the game folder. Skipped
//! otherwise.
//!
//! Everything is in one test because a process can only start Il2Cpp once.

#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use hao_il2cpp_runtime::{Class, Error, Il2Cpp, NativeKind, Object};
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
    let text = il2cpp.string("on fire").unwrap().0;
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
