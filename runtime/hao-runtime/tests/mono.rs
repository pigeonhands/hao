#![cfg(feature = "mono")]

use hao::{
    dotnet::{
        entries::{
            well_known::{ExceptionMethod, GcMethod, SystemType},
            Field, Method, TypeDef,
        },
        il::{Instruction, MethodBody, OpCode, Operand},
        md::streams::tables_stream::{FieldFlags, MethodFlags, TypeAttributes},
        module::{ModuleKind, TargetRuntime},
        signature::{FieldSig, MethodSig, TypeSig},
    },
    Module,
};
use hao_runtime::{MonoOptions, Runtime};
use std::{
    cell::RefCell,
    ffi::c_void,
    sync::{RwLock, RwLockReadGuard, RwLockWriteGuard},
};

fn exports_assembly(name: &str) -> Vec<u8> {
    let mut module = Module::new(name, ModuleKind::Dll, TargetRuntime::NetFramework);
    let object = module.corlib_type(SystemType::Object).unwrap();
    let exports = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
        "Native",
        "Exports",
        Some(object),
    ));
    let add = exports.add_method(Method::new(
        MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
        "Add",
        MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32, TypeSig::INT32]),
    ));
    add.get_mut().body = Some(MethodBody {
        instructions: vec![
            Instruction::ldarg(0),
            Instruction::ldarg(1),
            Instruction::simple(OpCode::Add),
            Instruction::ret(),
        ],
        ..Default::default()
    });
    let int32 = module.corlib_type(SystemType::Int32).unwrap();
    let add_static = |name: &str, signature: MethodSig, instructions: Vec<Instruction>| {
        let method = exports.add_method(Method::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            name,
            signature,
        ));
        method.get_mut().body = Some(MethodBody {
            instructions,
            ..Default::default()
        });
    };
    add_static(
        "Boxed",
        MethodSig::new_static(TypeSig::OBJECT, vec![TypeSig::INT32]),
        vec![
            Instruction::ldarg(0),
            Instruction::new(OpCode::Box, Operand::Token(int32.clone().into())),
            Instruction::ret(),
        ],
    );
    add_static(
        "Unboxed",
        MethodSig::new_static(TypeSig::INT32, vec![TypeSig::OBJECT, TypeSig::INT32]),
        vec![
            Instruction::ldarg(0),
            Instruction::new(OpCode::Unbox_Any, Operand::Token(int32.clone().into())),
            Instruction::ldarg(1),
            Instruction::simple(OpCode::Add),
            Instruction::ret(),
        ],
    );
    add_static(
        "Reboxed",
        MethodSig::new_static(TypeSig::OBJECT, vec![TypeSig::OBJECT, TypeSig::INT32]),
        vec![
            Instruction::ldarg(0),
            Instruction::new(OpCode::Unbox_Any, Operand::Token(int32.clone().into())),
            Instruction::ldarg(1),
            Instruction::simple(OpCode::Add),
            Instruction::new(OpCode::Box, Operand::Token(int32.clone().into())),
            Instruction::ret(),
        ],
    );
    add_static(
        "Between",
        MethodSig::new_static(
            TypeSig::INT32,
            vec![
                TypeSig::INT32,
                TypeSig::OBJECT,
                TypeSig::INT32,
                TypeSig::OBJECT,
            ],
        ),
        vec![
            Instruction::ldarg(0),
            Instruction::ldarg(1),
            Instruction::new(OpCode::Unbox_Any, Operand::Token(int32.clone().into())),
            Instruction::simple(OpCode::Add),
            Instruction::ldarg(2),
            Instruction::simple(OpCode::Add),
            Instruction::ldarg(3),
            Instruction::new(OpCode::Unbox_Any, Operand::Token(int32.clone().into())),
            Instruction::simple(OpCode::Add),
            Instruction::ret(),
        ],
    );
    add_static(
        "Halve",
        MethodSig::new_static(TypeSig::FLOAT64, vec![TypeSig::INT32, TypeSig::OBJECT]),
        vec![
            Instruction::ldarg(0),
            Instruction::ldarg(1),
            Instruction::new(OpCode::Unbox_Any, Operand::Token(int32.clone().into())),
            Instruction::simple(OpCode::Add),
            Instruction::simple(OpCode::Conv_R8),
            Instruction::new(OpCode::Ldc_R8, Operand::Float64(2.0)),
            Instruction::simple(OpCode::Div),
            Instruction::ret(),
        ],
    );
    // `public class Native.Holder { public object Held; }`
    let object_type = module.corlib_type(SystemType::Object).unwrap();
    let holder = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "Native",
        "Holder",
        Some(object_type.clone()),
    ));
    let held = holder.add_field(Field::new(
        FieldFlags::Public,
        "Held",
        FieldSig::new(TypeSig::OBJECT),
    ));
    let object_constructor = module
        .import_corlib_method(
            SystemType::Object,
            ".ctor",
            MethodSig::new_instance(TypeSig::VOID, vec![]),
        )
        .unwrap();
    let new_holder = holder.add_method(Method::new_ctor(vec![]));
    new_holder.get_mut().body = Some(MethodBody {
        instructions: vec![
            Instruction::ldarg(0),
            Instruction::new(OpCode::Call, Operand::Token(object_constructor)),
            Instruction::ret(),
        ],
        ..Default::default()
    });
    add_static(
        "NewHolder",
        MethodSig::new_static(TypeSig::OBJECT, vec![]),
        vec![Instruction::newobj(new_holder), Instruction::ret()],
    );
    add_static(
        "HeldBy",
        MethodSig::new_static(TypeSig::OBJECT, vec![TypeSig::OBJECT]),
        vec![
            Instruction::ldarg(0),
            Instruction::new(OpCode::Ldfld, Operand::Token(held.into())),
            Instruction::ret(),
        ],
    );
    // `new object[] { (object)first, null, (object)(first + 2) }`
    add_static(
        "Items",
        MethodSig::new_static(TypeSig::OBJECT, vec![TypeSig::INT32]),
        vec![
            Instruction::new(OpCode::Ldc_I4, Operand::Int32(3)),
            Instruction::new(OpCode::Newarr, Operand::Token(object_type.into())),
            Instruction::simple(OpCode::Dup),
            Instruction::new(OpCode::Ldc_I4, Operand::Int32(0)),
            Instruction::ldarg(0),
            Instruction::new(OpCode::Box, Operand::Token(int32.clone().into())),
            Instruction::simple(OpCode::Stelem_Ref),
            Instruction::simple(OpCode::Dup),
            Instruction::new(OpCode::Ldc_I4, Operand::Int32(2)),
            Instruction::ldarg(0),
            Instruction::new(OpCode::Ldc_I4, Operand::Int32(2)),
            Instruction::simple(OpCode::Add),
            Instruction::new(OpCode::Box, Operand::Token(int32.clone().into())),
            Instruction::simple(OpCode::Stelem_Ref),
            Instruction::ret(),
        ],
    );
    let collect = module.import_well_known_method(GcMethod::Collect).unwrap();
    add_static(
        "Collect",
        MethodSig::new_static(TypeSig::VOID, vec![]),
        vec![
            Instruction::new(OpCode::Call, Operand::Token(collect)),
            Instruction::ret(),
        ],
    );
    let to_string = module
        .import_corlib_method(
            SystemType::Object,
            "ToString",
            MethodSig::new_instance(TypeSig::STRING, vec![]),
        )
        .unwrap();
    add_static(
        "TextOf",
        MethodSig::new_static(TypeSig::STRING, vec![TypeSig::OBJECT]),
        vec![
            Instruction::ldarg(0),
            Instruction::new(OpCode::Callvirt, Operand::Token(to_string)),
            Instruction::ret(),
        ],
    );
    add_static(
        "Name",
        MethodSig::new_static(TypeSig::STRING, vec![]),
        vec![Instruction::ldstr("exports"), Instruction::ret()],
    );
    let exception_ctor = module
        .import_well_known_method(ExceptionMethod::NewMessage)
        .unwrap();
    let fail = exports.add_method(Method::new(
        MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
        "Fail",
        MethodSig::new_static(TypeSig::VOID, vec![]),
    ));
    fail.get_mut().body = Some(MethodBody {
        instructions: vec![
            Instruction::ldstr("boom"),
            Instruction::newobj(exception_ctor),
            Instruction::simple(OpCode::Throw),
        ],
        ..Default::default()
    });
    module.write().unwrap()
}

/// Held shared by every test while it runs, and alone by a test that forces
/// a collection. Mono's collector waits for each attached thread to reach a
/// safe point, which a thread blocked outside the runtime (a test joining
/// the threads it started, say) does not do: a collection forced meanwhile
/// would wait for a test that is itself waiting to get into the runtime.
static COLLECTIONS: RwLock<()> = RwLock::new(());

/// A test's hold on [`COLLECTIONS`].
enum Turn {
    Shared {
        _held: RwLockReadGuard<'static, ()>,
    },
    Alone {
        _held: RwLockWriteGuard<'static, ()>,
    },
}

thread_local! {
    /// The calling test's turn, given up when its thread ends.
    static TURN: RefCell<Option<Turn>> = const { RefCell::new(None) };
}

/// Starts the system Mono, or returns `None` after printing a skip notice.
/// Functional tests only run where a `libmonosgen-2.0` is installed; without
/// one `Runtime::mono` fails and the test is skipped rather than failed.
fn mono() -> Option<Runtime> {
    TURN.with_borrow_mut(|turn| {
        turn.get_or_insert_with(|| Turn::Shared {
            _held: COLLECTIONS.read().unwrap_or_else(|held| held.into_inner()),
        });
    });
    start_mono()
}

/// As [`mono`], for a test that forces collections: no other test is in the
/// runtime while it runs.
fn mono_alone() -> Option<Runtime> {
    TURN.with_borrow_mut(|turn| {
        *turn = Some(Turn::Alone {
            _held: COLLECTIONS.write().unwrap_or_else(|held| held.into_inner()),
        });
    });
    start_mono()
}

fn start_mono() -> Option<Runtime> {
    match Runtime::mono(&MonoOptions::default()) {
        Ok(r) => Some(r),
        Err(e) => {
            eprintln!("skipping: {}", e);
            None
        }
    }
}

#[test]
fn call_generated_method_through_mono_thunk() {
    let Some(runtime) = mono() else { return };
    runtime
        .load_assembly_bytes("MonoExports", &exports_assembly("MonoExports"))
        .unwrap();
    let add = runtime
        .function_pointer("MonoExports", "Native.Exports", "Add")
        .unwrap();
    let add: extern "C" fn(i32, i32, *mut *mut c_void) -> i32 = unsafe { std::mem::transmute(add) };
    let mut exception = std::ptr::null_mut();
    assert_eq!(add(40, 2, &mut exception), 42);
    assert!(exception.is_null());
}

#[test]
fn type_names_lists_generated_type() {
    let Some(runtime) = mono() else { return };
    runtime
        .load_assembly_bytes("MonoTypeNames", &exports_assembly("MonoTypeNames"))
        .unwrap();
    let types = runtime.type_names("MonoTypeNames").unwrap();
    assert!(
        types.iter().any(|t| t == "Native.Exports"),
        "expected Native.Exports in {:?}",
        types
    );
    // Row 1, the synthesised `<Module>` type, must be skipped.
    assert!(!types.iter().any(|t| t == "<Module>"), "{:?}", types);
}

#[test]
fn method_names_lists_generated_method() {
    let Some(runtime) = mono() else { return };
    runtime
        .load_assembly_bytes("MonoMethodNames", &exports_assembly("MonoMethodNames"))
        .unwrap();
    let methods = runtime
        .method_names("MonoMethodNames", "Native.Exports")
        .unwrap();
    assert!(
        methods.iter().any(|m| m == "Add"),
        "expected Add in {:?}",
        methods
    );
}

#[test]
fn find_method_matches_by_arity() {
    let Some(runtime) = mono() else { return };
    runtime
        .load_assembly_bytes("MonoFindMethod", &exports_assembly("MonoFindMethod"))
        .unwrap();
    // Arity 2 resolves `Add(int, int)`; the pointer is managed-calling-convention
    // with no trailing exception argument.
    let add = runtime
        .find_method_from_loaded("MonoFindMethod", "Native.Exports", "Add", 2)
        .unwrap();
    assert!(!add.is_null());
    let add: extern "C" fn(i32, i32) -> i32 = unsafe { std::mem::transmute(add) };
    assert_eq!(add(40, 2), 42);
    // No overload takes 5 parameters.
    assert!(runtime
        .find_method_from_loaded("MonoFindMethod", "Native.Exports", "Add", 5)
        .is_err());
}

#[test]
fn enumerate_null_is_empty() {
    let Some(runtime) = mono() else { return };
    assert_eq!(
        unsafe { runtime.enumerate(0) }.unwrap(),
        Vec::<usize>::new()
    );
}

#[test]
fn warm_enumerate_resolves_corlib_methods() {
    let Some(runtime) = mono() else { return };
    runtime.warm_enumerate().unwrap();
    // Idempotent.
    runtime.warm_enumerate().unwrap();
}

#[test]
fn a_thrown_exception_reports_its_type_and_message() {
    let Some(runtime) = mono() else { return };
    runtime
        .load_assembly_bytes("MonoThrows", &exports_assembly("MonoThrows"))
        .unwrap();
    let fail = runtime
        .method_handle("MonoThrows", "Native.Exports", "Fail", 0, &[])
        .unwrap();
    // SAFETY: `Fail` is static and takes nothing.
    match unsafe { runtime.invoke_method(fail, 0, &[]) } {
        Err(hao_runtime::Error::Managed { type_name, message }) => {
            assert_eq!(type_name, "System.Exception");
            assert_eq!(message, "boom");
        }
        other => panic!("expected a managed exception, got {other:?}"),
    }
}

#[test]
fn object_and_string_results_are_handed_over_rooted() {
    let Some(runtime) = mono() else { return };
    runtime
        .load_assembly_bytes("MonoRooted", &exports_assembly("MonoRooted"))
        .unwrap();
    let entry = |method| {
        runtime
            .method_pointer("MonoRooted", "Native.Exports", method)
            .unwrap() as usize
    };
    // SAFETY: each pointer is called with its method's arguments.
    unsafe {
        let boxed = runtime
            .call_returning_handle(entry("Boxed"), &[41])
            .unwrap();
        assert!(!boxed.is_null());
        let sum = runtime.call_on_handle(entry("Unboxed"), &boxed, &[1]);
        assert_eq!(sum.unwrap() as i32, 42);
        let name = runtime.call_returning_string(entry("Name"), &[]).unwrap();
        assert_eq!(name.as_deref(), Some("exports"));
        let reboxed = runtime
            .call_on_handle_returning_handle(entry("Reboxed"), &boxed, &[2])
            .unwrap();
        assert!(!reboxed.is_null());
        let text = runtime.call_on_handle_returning_string(entry("TextOf"), &reboxed, &[]);
        assert_eq!(text.unwrap().as_deref(), Some("43"));
        assert!(matches!(
            runtime.call_on_handle_returning_handle(entry("Reboxed"), &boxed, &[0; 6]),
            Err(hao_runtime::Error::TooManyArguments { given: 6, max: 5 })
        ));
    }
}

#[test]
fn handles_are_passed_in_any_argument_position() {
    use hao_runtime::{HandleCallArgument, HandleCallResult, HandleCallResultKind};

    let Some(runtime) = mono() else { return };
    runtime
        .load_assembly_bytes("MonoAnyPosition", &exports_assembly("MonoAnyPosition"))
        .unwrap();
    let entry = |method| {
        runtime
            .method_pointer("MonoAnyPosition", "Native.Exports", method)
            .unwrap() as usize
    };
    // SAFETY: each pointer is called with its method's arguments.
    unsafe {
        let boxed = |value| runtime.call_returning_handle(entry("Boxed"), &[value]);
        let (forty, two) = (boxed(40).unwrap(), boxed(2).unwrap());
        let between = [
            HandleCallArgument::Integer(100),
            HandleCallArgument::Handle(&forty),
            HandleCallArgument::Integer(1000),
            HandleCallArgument::Handle(&two),
        ];
        let sum =
            runtime.call_with_handles(entry("Between"), &between, HandleCallResultKind::Integer);
        assert!(matches!(sum, Ok(HandleCallResult::Integer(value)) if value as i32 == 1142));

        let after_an_integer = [
            HandleCallArgument::Integer(1),
            HandleCallArgument::Handle(&two),
        ];
        let halved = runtime.call_with_handles(
            entry("Halve"),
            &after_an_integer,
            HandleCallResultKind::Float64,
        );
        assert!(matches!(halved, Ok(HandleCallResult::Float64(value)) if value == 1.5));

        let receiver_first = [
            HandleCallArgument::Handle(&forty),
            HandleCallArgument::Integer(3),
        ];
        let reboxed = runtime.call_with_handles(
            entry("Reboxed"),
            &receiver_first,
            HandleCallResultKind::Handle,
        );
        let HandleCallResult::Handle(reboxed) = reboxed.unwrap() else {
            panic!("expected a handle");
        };
        let text = runtime.call_with_handles(
            entry("TextOf"),
            &[HandleCallArgument::Handle(&reboxed)],
            HandleCallResultKind::String,
        );
        match text.unwrap() {
            HandleCallResult::String(text) => assert_eq!(text.as_deref(), Some("43")),
            other => panic!("expected a string, got {other:?}"),
        }

        // Neither pointer is called: the arguments are checked first.
        let with_a_float = [
            HandleCallArgument::Handle(&forty),
            HandleCallArgument::Float64(0.5),
        ];
        let refused =
            runtime.call_with_handles(usize::MAX, &with_a_float, HandleCallResultKind::Nothing);
        match refused {
            Err(hao_runtime::Error::UnsupportedOnBackend { backend, op }) => {
                assert_eq!(backend, hao_runtime::Backend::Mono);
                assert_eq!(op, "call_with_handles with a floating-point argument");
            }
            other => panic!("expected a float argument to be unsupported, got {other:?}"),
        }
        let seven = [HandleCallArgument::Integer(0); 7];
        assert!(matches!(
            runtime.call_with_handles(usize::MAX, &seven, HandleCallResultKind::Nothing),
            Err(hao_runtime::Error::TooManyArguments { given: 7, max: 6 })
        ));
    }
    // Nothing is generated on Mono, so there is nothing to prepare.
    runtime
        .warm_handle_call(&[], HandleCallResultKind::Nothing)
        .unwrap();
}

#[test]
fn the_object_behind_a_handle_is_read_written_walked_and_compared() {
    let Some(runtime) = mono_alone() else { return };
    runtime
        .load_assembly_bytes("MonoContents", &exports_assembly("MonoContents"))
        .unwrap();
    let entry = |method| {
        runtime
            .method_pointer("MonoContents", "Native.Exports", method)
            .unwrap() as usize
    };
    let held = runtime
        .field_offset("MonoContents", "Native.Holder", "Held")
        .unwrap();
    let collect = || unsafe { runtime.invoke(entry("Collect"), &[]) }.unwrap();
    let text_of = |handle: &hao_runtime::ObjectHandle| {
        unsafe { runtime.call_on_handle_returning_string(entry("TextOf"), handle, &[]) }.unwrap()
    };
    // SAFETY: each pointer is called with its method's arguments, and `held`
    // is the offset of `Holder::Held`, an object field.
    unsafe {
        let holder = runtime
            .call_returning_handle(entry("NewHolder"), &[])
            .unwrap();
        assert!(holder.read_object_field(held).unwrap().is_null());

        let boxed = runtime
            .call_returning_handle(entry("Boxed"), &[41])
            .unwrap();
        holder.write_object_field(held, &boxed).unwrap();
        let same_value = runtime
            .call_returning_handle(entry("Boxed"), &[41])
            .unwrap();
        // The field is the only reference left to the boxed 41.
        let clone = boxed.try_clone().unwrap();
        drop(boxed);
        collect();
        let read = holder.read_object_field(held).unwrap();
        assert_eq!(text_of(&read).as_deref(), Some("41"));
        assert!(read.is_same_object(&clone).unwrap());
        assert!(!read.is_same_object(&same_value).unwrap());
        drop((clone, read));
        collect();
        // Managed code reads what was written.
        let by_managed_code = runtime
            .call_on_handle_returning_handle(entry("HeldBy"), &holder, &[])
            .unwrap();
        assert_eq!(text_of(&by_managed_code).as_deref(), Some("41"));
        assert!(by_managed_code
            .is_same_object(&holder.read_object_field(held).unwrap())
            .unwrap());

        let nothing = hao_runtime::ObjectHandle::from_raw(&runtime, 0);
        holder.write_object_field(held, &nothing).unwrap();
        assert!(holder.read_object_field(held).unwrap().is_null());
        assert!(matches!(
            nothing.read_object_field(held),
            Err(hao_runtime::Error::Memory(_))
        ));
        assert!(nothing.is_same_object(&nothing).unwrap());
        assert!(!nothing.is_same_object(&holder).unwrap());

        let items = runtime.call_returning_handle(entry("Items"), &[7]).unwrap();
        let elements = items.enumerate_objects(10).unwrap();
        assert_eq!(elements.len(), 3);
        drop(items);
        collect();
        assert_eq!(text_of(&elements[0]).as_deref(), Some("7"));
        assert!(elements[1].is_null());
        assert_eq!(text_of(&elements[2]).as_deref(), Some("9"));

        let items = runtime.call_returning_handle(entry("Items"), &[1]).unwrap();
        assert_eq!(items.enumerate_objects(1).unwrap().len(), 1);
        assert!(nothing.enumerate_objects(10).unwrap().is_empty());
        match holder.enumerate_objects(10) {
            Err(hao_runtime::Error::Managed { type_name, .. }) => {
                assert_eq!(type_name, "System.InvalidCastException")
            }
            other => panic!("expected a cast failure, got {other:?}"),
        }
    }
}

#[test]
fn any_object_is_pinned_at_its_address() {
    let Some(runtime) = mono_alone() else { return };
    runtime
        .load_assembly_bytes("MonoPinned", &exports_assembly("MonoPinned"))
        .unwrap();
    let entry = |method| {
        runtime
            .method_pointer("MonoPinned", "Native.Exports", method)
            .unwrap() as usize
    };
    let collect = || unsafe { runtime.invoke(entry("Collect"), &[]) }.unwrap();
    // SAFETY: each pointer is called with its method's arguments.
    unsafe {
        let boxed = runtime
            .call_returning_handle(entry("Boxed"), &[41])
            .unwrap();
        let pinned = boxed.pin().unwrap();
        assert_ne!(pinned.address(), 0);
        assert!(pinned.handle().is_same_object(&boxed).unwrap());
        for _ in 0..3 {
            collect();
            assert_eq!(boxed.target_address().unwrap(), pinned.address());
            // The boxed int, read at the pinned address.
            let value = runtime.unbox(pinned.address()).unwrap() as *const i32;
            assert_eq!(value.read(), 41);
        }
        // The pin outlives the handle it was made from.
        drop(boxed);
        collect();
        let text = runtime.call_on_handle_returning_string(entry("TextOf"), pinned.handle(), &[]);
        assert_eq!(text.unwrap().as_deref(), Some("41"));

        // A class instance with a reference in it is pinned like any other.
        let holder = runtime
            .call_returning_handle(entry("NewHolder"), &[])
            .unwrap();
        let pinned_holder = holder.pin().unwrap();
        collect();
        assert_eq!(holder.target_address().unwrap(), pinned_holder.address());
        let held_at = holder
            .with_pinned_address(|address| {
                collect();
                address
            })
            .unwrap();
        assert_eq!(held_at, pinned_holder.address());

        let nothing = hao_runtime::ObjectHandle::from_raw(&runtime, 0);
        assert_eq!(nothing.pin().unwrap().address(), 0);
        assert_eq!(nothing.with_pinned_address(|address| address).unwrap(), 0);
    }
}

#[test]
fn a_handle_from_an_address_reports_it_and_clones() {
    let Some(runtime) = mono() else { return };
    runtime
        .load_assembly_bytes("MonoHandles", &exports_assembly("MonoHandles"))
        .unwrap();
    let text_of = runtime
        .method_pointer("MonoHandles", "Native.Exports", "TextOf")
        .unwrap() as usize;
    // The address stays in this attached thread's frame, which the collector
    // scans, so the string neither moves nor dies while it is held here.
    let made = runtime.new_managed_string("kept").unwrap();
    // SAFETY: `made` is a live string on this thread's stack.
    let original =
        unsafe { hao_runtime::ObjectHandle::from_object_address(&runtime, made.addr()) }.unwrap();
    assert!(!original.is_null());
    assert_eq!(original.target_address().unwrap(), made.addr());
    let clone = original.try_clone().unwrap();
    assert!(!clone.is_null());
    assert_ne!(clone.as_raw(), original.as_raw());
    assert_eq!(clone.target_address().unwrap(), made.addr());
    drop(original);
    // SAFETY: `TextOf` takes one object.
    let text = unsafe { runtime.call_on_handle_returning_string(text_of, &clone, &[]) };
    assert_eq!(text.unwrap().as_deref(), Some("kept"));
    // The address read back names the same string.
    // SAFETY: the handle keeps the string alive and `made` keeps it in place.
    let read_back = unsafe { hao_runtime::ClrObject::from_addr(clone.target_address().unwrap()) };
    assert_eq!(
        runtime.read_managed_string(read_back).unwrap().as_deref(),
        Some("kept")
    );
    assert_eq!(made.addr(), read_back.addr());

    // SAFETY: address 0 is `null`.
    let nothing = unsafe { hao_runtime::ObjectHandle::from_object_address(&runtime, 0) }.unwrap();
    assert!(nothing.is_null());
    assert_eq!(nothing.target_address().unwrap(), 0);
    assert!(nothing.try_clone().unwrap().is_null());
}

#[test]
fn strings_cross_in_both_directions() {
    let Some(runtime) = mono() else { return };
    let made = runtime.new_managed_string("héllo, 世界").unwrap();
    assert!(!made.is_null());
    assert_eq!(
        runtime.read_managed_string(made).unwrap().as_deref(),
        Some("héllo, 世界")
    );
    assert_eq!(
        runtime
            .read_managed_string(hao_runtime::ClrObject::NULL)
            .unwrap(),
        None
    );
}

/// Whether the calling thread is attached to Mono: `mono_domain_get` is null
/// on a thread Mono doesn't know.
#[test]
fn a_binding_missing_before_its_assembly_loads_resolves_after() {
    let Some(runtime) = mono() else { return };
    static ADD: hao_runtime::Binding =
        unsafe { hao_runtime::Binding::new("MonoLoadedLater", "Native.Exports", "Add", 2) };
    for _ in 0..3 {
        assert!(ADD.resolve(&runtime).is_err());
    }
    runtime
        .load_assembly_bytes("MonoLoadedLater", &exports_assembly("MonoLoadedLater"))
        .unwrap();
    assert_eq!(ADD.call2(&runtime, 40, 2).unwrap(), 42);
}

fn thread_is_attached() -> bool {
    let mono = native::Library::loaded("libmonosgen-2.0.so.1")
        .or_else(|_| native::Library::loaded("libmonosgen-2.0.so"))
        .expect("Mono is loaded");
    let domain_get: native::Symbol<unsafe extern "C" fn() -> *mut c_void> =
        unsafe { mono.get(c"mono_domain_get") }.unwrap();
    !unsafe { domain_get() }.is_null()
}

#[test]
fn binding_calls_attach_the_calling_thread() {
    let Some(runtime) = mono() else { return };
    runtime
        .load_assembly_bytes("MonoBindingAttach", &exports_assembly("MonoBindingAttach"))
        .unwrap();
    // SAFETY: `Native.Exports::Add(int, int) -> int`, called with two integers.
    static ADD: hao_runtime::Binding =
        unsafe { hao_runtime::Binding::new("MonoBindingAttach", "Native.Exports", "Add", 2) };
    // Resolved (and cached) here, so the call below does no lookup of its own.
    ADD.resolve(&runtime).unwrap();

    let on_thread = std::thread::spawn(move || {
        let attached_before = thread_is_attached();
        let sum = ADD.call2(&runtime, 40, 2).unwrap();
        (attached_before, sum, thread_is_attached())
    })
    .join()
    .unwrap();
    assert_eq!(on_thread, (false, 42, true));
}

/// The thread that started Mono is attached already. Attaching it again while
/// other threads hold the domain lock (here: loading and compiling) must not
/// abort the process, so each round runs in a process of its own.
#[test]
fn the_thread_that_started_mono_attaches_under_contention() {
    const IN_CHILD: &str = "HAO_MONO_ATTACH_CHILD";
    const TEST: &str = "the_thread_that_started_mono_attaches_under_contention";
    if std::env::var_os(IN_CHILD).is_none() {
        for round in 0..40 {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", TEST, "--nocapture"])
                .env(IN_CHILD, "1")
                // A crash is reported through the exit status alone.
                .env("MONO_CRASH_NOFILE", "1")
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "round {round} failed ({:?}):\n{}",
                output.status,
                String::from_utf8_lossy(&output.stderr)
                    .lines()
                    .take(4)
                    .collect::<Vec<_>>()
                    .join("\n")
            );
        }
        return;
    }
    let Some(runtime) = mono() else { return };
    let busy: Vec<_> = (0..32)
        .map(|index| {
            let runtime = runtime.clone();
            std::thread::spawn(move || {
                let name = format!("MonoContention{index}");
                runtime
                    .load_assembly_bytes(&name, &exports_assembly(&name))
                    .unwrap();
                runtime
                    .function_pointer(&name, "Native.Exports", "Add")
                    .unwrap();
            })
        })
        .collect();
    runtime
        .load_assembly_bytes(
            "MonoContentionStarter",
            &exports_assembly("MonoContentionStarter"),
        )
        .unwrap();
    for thread in busy {
        thread.join().unwrap();
    }
}
