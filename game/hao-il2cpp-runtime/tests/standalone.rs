//! Loads a real game's Il2Cpp runtime into the test process (without Unity) and
//! hooks its code. Set `HAO_IL2CPP_GAME` to the game folder. Skipped otherwise.
//!
//! Everything is in one test because a process can only start Il2Cpp once.

#![cfg(target_os = "linux")]

use std::sync::atomic::{AtomicBool, Ordering};

use hao_il2cpp_runtime::{
    original, Error, Il2Cpp, Il2CppString, Il2CppValue, MethodInfo, Object, Original, TypeInfo,
};

#[repr(C)]
#[derive(Clone, Copy)]
struct Scene {
    handle: i32,
}

unsafe impl Il2CppValue for Scene {
    fn matches(ty: TypeInfo) -> bool {
        ty.is_value_type("UnityEngine.SceneManagement", "Scene")
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Vector2 {
    x: f32,
    y: f32,
}

unsafe impl Il2CppValue for Vector2 {
    fn matches(ty: TypeInfo) -> bool {
        ty.is_value_type("UnityEngine", "Vector2")
    }
}

static INIT_CALLBACK_RAN: AtomicBool = AtomicBool::new(false);

type Concat = extern "C" fn(Il2CppString, Il2CppString, MethodInfo) -> Il2CppString;

/// Calls the original with its arguments swapped.
extern "C" fn swapped_concat(a: Il2CppString, b: Il2CppString, method: MethodInfo) -> Il2CppString {
    let concat = original!(Concat);
    concat(b, a, method)
}

#[test]
fn hooks_il2cpp_code() {
    let Some(game) = std::env::var_os("HAO_IL2CPP_GAME").map(std::path::PathBuf::from) else {
        eprintln!("skipping: set HAO_IL2CPP_GAME to an Il2Cpp game folder");
        return;
    };
    let data_dir = std::fs::read_dir(&game)
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.path().join("il2cpp_data")))
        .find(|p| p.join("Metadata/global-metadata.dat").exists())
        .unwrap();

    // Registered before the game binary is loaded, as a mod loaded with LD_PRELOAD would be.
    hao_il2cpp_runtime::on_init(|il2cpp| {
        il2cpp.class("mscorlib", "System", "String")?;
        INIT_CALLBACK_RAN.store(true, Ordering::SeqCst);
        Ok(())
    });

    let il2cpp = Il2Cpp::load(hao_il2cpp_runtime::find_game_assembly(&game).unwrap()).unwrap();
    il2cpp.init_standalone(&data_dir).unwrap();
    assert!(
        INIT_CALLBACK_RAN.load(Ordering::SeqCst),
        "the il2cpp_init hook did not run the callback"
    );
    assert_eq!(
        hao_il2cpp_runtime::init_thread(),
        Some(std::thread::current().id())
    );

    let string = il2cpp.class("mscorlib", "System", "String").unwrap();
    assert_eq!((string.namespace(), string.name()), ("System", "String"));
    // Objects start with a two pointer header (class and monitor).
    assert_eq!(
        string.field_offset("_stringLength").unwrap(),
        2 * std::mem::size_of::<usize>()
    );

    // Fields are available with their name, type, offset and static flag.
    let length = string.field("_stringLength").unwrap();
    assert_eq!(length.name(), "_stringLength");
    assert_eq!(length.type_name(), "System.Int32");
    assert!(!length.is_static());
    assert_eq!(length.offset(), 2 * std::mem::size_of::<usize>());
    // String.Empty is a static field.
    let empty = string.fields().find(|f| f.name() == "Empty").unwrap();
    assert!(empty.is_static());
    assert_eq!(empty.type_name(), "System.String");
    // A static field is read from the class, whichever accessor is used.
    let empty_string: Il2CppString = unsafe { empty.read_static() };
    assert_eq!(empty_string.to_rust().as_deref(), Some(""));
    let through_read: Il2CppString = unsafe { empty.read(Object::NULL) };
    assert_eq!(through_read, empty_string);

    // An object is stored in a static field, and in a field of an object.
    let other = il2cpp.string("other").unwrap();
    unsafe { empty.write_object(None, other.as_object()) }.unwrap();
    let stored: Il2CppString = unsafe { empty.read_static() };
    unsafe { empty.write_object(None, empty_string.as_object()) }.unwrap();
    assert_eq!(stored, other);
    let exception = il2cpp.class("mscorlib", "System", "Exception").unwrap();
    let message = exception.field("_message").unwrap();
    let thrown = exception.new_object();
    unsafe { message.write_object(Some(thrown), other.as_object()) }.unwrap();
    let stored: Il2CppString = unsafe { message.read(thrown) };
    assert_eq!(stored.to_rust().as_deref(), Some("other"));
    assert!(matches!(
        unsafe { message.write_object(None, other.as_object()) },
        Err(Error::Value(_))
    ));

    // The class hierarchy, and a type's class.
    let object_class = il2cpp.class("mscorlib", "System", "Object").unwrap();
    let format_exception = il2cpp
        .class("mscorlib", "System", "FormatException")
        .unwrap();
    assert!(object_class.parent().is_none());
    assert_eq!(exception.parent().unwrap().as_ptr(), object_class.as_ptr());
    assert!(format_exception.is_subclass_of(exception));
    assert!(format_exception.is_subclass_of(format_exception));
    assert!(!exception.is_subclass_of(format_exception));
    let length_type = unsafe { (il2cpp.api().il2cpp_field_get_type)(length.as_ptr()) };
    assert_eq!(
        unsafe { il2cpp.class_from_type(length_type) }
            .unwrap()
            .name(),
        "Int32"
    );

    // Arrays by element type, and the raw length function.
    let bytes = il2cpp.byte_array(&[1, 2, 3]).unwrap();
    assert_eq!(
        unsafe { (il2cpp.api().il2cpp_array_length)(bytes.as_ptr()) },
        3
    );
    let bytes = unsafe { hao_il2cpp_runtime::Array::<u8>::from_object(bytes) };
    assert_eq!(bytes.to_vec(), [1, 2, 3]);
    let scenes_array = unsafe {
        hao_il2cpp_runtime::Array::new(
            il2cpp,
            il2cpp
                .class(
                    "UnityEngine.CoreModule",
                    "UnityEngine.SceneManagement",
                    "Scene",
                )
                .unwrap(),
            &[Scene { handle: 7 }, Scene { handle: 9 }],
        )
    }
    .unwrap();
    assert_eq!(scenes_array.len(), 2);
    assert_eq!(scenes_array.get(1).unwrap().handle, 9);
    assert_eq!(
        unsafe { il2cpp.class_of(scenes_array.object()) }.name(),
        "Scene[]"
    );

    // A thread attaches to call managed code and detaches before it ends.
    std::thread::spawn(move || {
        il2cpp.detach_thread(); // not attached: nothing to do
        il2cpp.attach_thread();
        assert_eq!(
            il2cpp.string("on a thread").unwrap().to_rust().unwrap(),
            "on a thread"
        );
        il2cpp.detach_thread();
    })
    .join()
    .unwrap();

    let method = string
        .methods()
        .find(|m| m.signature() == "static System.String Concat(System.String, System.String)")
        .unwrap();
    // The signature's parts are available separately, not only as the string.
    assert!(!method.is_instance());
    assert_eq!(method.name(), "Concat");
    assert_eq!(method.return_type_name(), "System.String");
    assert_eq!(method.parameter_count(), 2);
    let params: Vec<_> = method.parameters().collect();
    assert_eq!(params.len(), 2);
    assert!(params.iter().all(|p| p.type_name == "System.String"));
    assert_eq!(method.parameter_type_name(0), "System.String");
    let concat: Concat = unsafe { std::mem::transmute(method.code().unwrap()) };
    let call = |a: &str, b: &str| unsafe {
        il2cpp
            .read_string(
                concat(
                    il2cpp.string(a).unwrap(),
                    il2cpp.string(b).unwrap(),
                    method.as_ptr(),
                )
                .as_object(),
            )
            .unwrap()
    };
    assert_eq!(call("Kia ", "ora"), "Kia ora");

    // Resolve the same method by its metadata token, closing the loop with the
    // (image, token) identity hao-il2cpp emits for proxies: Il2Cpp::method is the
    // online mirror of hao_il2cpp's offline Binary::method_pointer.
    let token = method.token();
    assert_eq!(token >> 24, 0x06, "a MethodDef token, got {token:#x}");
    let by_token = il2cpp.method("mscorlib", token).unwrap();
    assert_eq!(
        by_token.as_ptr(),
        method.as_ptr(),
        "token resolved to the same MethodInfo"
    );
    // The `.dll` suffix is accepted, and the token-resolved handle calls like any other.
    let also: Il2CppString = il2cpp
        .method("mscorlib.dll", token)
        .unwrap()
        .call((
            il2cpp.string("Kia ").unwrap(),
            il2cpp.string("ora").unwrap(),
        ))
        .unwrap();
    assert_eq!(also.to_rust().unwrap(), "Kia ora");
    // A token not present in the image is a clean error, not a crash.
    assert!(matches!(
        il2cpp.method("mscorlib", 0x0600_0000),
        Err(Error::NotFound(_))
    ));

    let hook = unsafe { method.hook_raw(swapped_concat as *mut u8) }.unwrap();
    assert_eq!(call("Kia ", "ora"), "oraKia ");

    hook.remove().unwrap();
    assert_eq!(call("Kia ", "ora"), "Kia ora");

    // Typed hooks: the closure's types are checked against the method.
    let hook = method
        .hook(
            |a: Il2CppString, b: Il2CppString, original: Original<_, Il2CppString>| {
                let joined = original.call((a, b)).to_rust().unwrap();
                Il2CppString::new(Il2Cpp::get().unwrap(), &joined.to_uppercase()).unwrap()
            },
        )
        .unwrap();
    assert_eq!(call("Kia ", "ora"), "KIA ORA");
    let mismatch = method.hook(|a: Il2CppString, _b: i32, _original: Original<_, Il2CppString>| a);
    assert!(
        matches!(mismatch, Err(Error::Signature(_))),
        "{:?}",
        mismatch.err()
    );
    assert!(matches!(
        method.hook(|a: Object, _original: Original<_, Object>| a),
        Err(Error::Signature(_))
    ));
    hook.remove().unwrap();

    let called: Il2CppString = method
        .call((il2cpp.string("a").unwrap(), il2cpp.string("b").unwrap()))
        .unwrap();
    assert_eq!(called.to_rust().unwrap(), "ab");
    assert!(matches!(
        method.call::<_, i32>((il2cpp.string("a").unwrap(), il2cpp.string("b").unwrap())),
        Err(Error::Signature(_))
    ));

    // A managed exception thrown under a hook unwinds through it to il2cpp_runtime_invoke.
    let parse = il2cpp
        .class("mscorlib", "System", "Int32")
        .unwrap()
        .method("Parse", 1)
        .unwrap();
    assert!(
        parse.signature().contains("Parse(System.String)"),
        "{}",
        parse.signature()
    );
    let parse_hook = parse
        .hook(|s: Il2CppString, original: Original<_, i32>| original.call((s,)) + 1)
        .unwrap();
    let invoke = |text: &str| {
        let mut args = [il2cpp.string(text).unwrap().as_object().as_ptr()];
        let mut exception = std::ptr::null_mut();
        let result = unsafe {
            (il2cpp.api().il2cpp_runtime_invoke)(
                parse.as_ptr(),
                std::ptr::null_mut(),
                args.as_mut_ptr(),
                &mut exception,
            )
        };
        (result, exception)
    };
    let (boxed, exception) = invoke("41");
    assert!(exception.is_null());
    // A boxed int's value follows the object header.
    assert_eq!(
        unsafe {
            hao_il2cpp_runtime::read_field::<i32>(
                Object::from_ptr(boxed),
                2 * std::mem::size_of::<usize>(),
            )
        },
        42
    );
    let (_, exception) = invoke("not a number");
    assert!(!exception.is_null());
    assert_eq!(
        unsafe { il2cpp.class_of(Object::from_ptr(exception)) }.name(),
        "FormatException"
    );
    parse_hook.remove().unwrap();

    // Structs declared in Rust, and enums as their underlying integer.
    let scenes = il2cpp
        .class(
            "UnityEngine.CoreModule",
            "UnityEngine.SceneManagement",
            "SceneManager",
        )
        .unwrap();
    let loaded = scenes.method("Internal_SceneLoaded", 2).unwrap();
    loaded.check_types::<(Scene, i32), ()>().unwrap();
    assert!(loaded.check_types::<(i32, i32), ()>().is_err());
    assert!(loaded.check_types::<(Scene, Vector2), ()>().is_err());
    let rect = il2cpp
        .class("UnityEngine.CoreModule", "UnityEngine", "RectTransform")
        .unwrap();
    rect.method("set_anchoredPosition", 1)
        .unwrap()
        .check_types::<(Object, Vector2), ()>()
        .unwrap();
    let game_object = il2cpp
        .class("UnityEngine.CoreModule", "UnityEngine", "GameObject")
        .unwrap();
    assert_eq!(
        unsafe { il2cpp.class_of(game_object.type_object()) }.name(),
        "RuntimeType"
    );
    assert_eq!(
        unsafe { il2cpp.class_of(game_object.new_object()) }.name(),
        "GameObject"
    );
    let pinned =
        hao_il2cpp_runtime::GcHandle::new(il2cpp, il2cpp.string("kept").unwrap().as_object());
    assert_eq!(
        unsafe { il2cpp.read_string(pinned.target()) }.as_deref(),
        Some("kept")
    );

    // A mod injected after the runtime has started: on_init runs straight away.
    static LATE_RAN: AtomicBool = AtomicBool::new(false);
    hao_il2cpp_runtime::on_init(|_| {
        LATE_RAN.store(true, Ordering::SeqCst);
        Ok(())
    });
    assert!(
        LATE_RAN.load(Ordering::SeqCst),
        "on_init after init should run immediately"
    );

    // The game quits while a mod's thread is attached and never detaches:
    // the shutdown returns instead of waiting for it.
    let (attached, is_attached) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        il2cpp.attach_thread();
        attached.send(()).unwrap();
        loop {
            std::thread::park();
        }
    });
    is_attached.recv().unwrap();
    let binary = native::Library::loaded(hao_il2cpp_runtime::find_game_assembly(&game).unwrap());
    let shutdown = binary.unwrap().get_ptr("il2cpp_shutdown").unwrap();
    let shutdown: extern "C" fn() = unsafe { std::mem::transmute(shutdown) };
    shutdown();
}
