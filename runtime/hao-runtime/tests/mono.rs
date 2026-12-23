#![cfg(feature = "mono")]

use hao::{
    dotnet::{
        entries::{
            well_known::{ArrayListMethod, ExceptionMethod, GcMethod, SystemType},
            Field, Method, TypeDef,
        },
        il::{Emitter, Instruction, MethodBody, OpCode, Operand},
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
    sync::{
        atomic::{AtomicBool, Ordering},
        RwLock, RwLockReadGuard, RwLockWriteGuard,
    },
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
/// a collection. A collection forced while another thread is inside
/// `mono_thread_attach` can leave the two waiting inside Mono for good: seen
/// about once in forty runs of this file without the lock, with Mono's
/// hybrid and cooperative thread suspension and not with its preemptive one.
/// A thread blocked outside the runtime is not the cause. It is GC-safe, and
/// a collection does not wait for it.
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
        run_in_child_processes(TEST, IN_CHILD, 40);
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

/// How many `Native.Lazy{n}` classes [`first_use_assembly`] declares.
const LAZY_CLASSES: usize = 12;

/// An assembly of classes that each run a static constructor the first time
/// one of their methods is called:
///
/// ```csharp
/// public static class Native.Lazy0 {          // ... to Lazy11
///     static int number; static double fraction; static string text; static object thing;
///     static Lazy0() { number = 7; fraction = 3.5; text = "lazy"; thing = new object(); }
///     public static int Number() => number;
///     public static double Fraction() => fraction;
///     public static string Text() => text;
///     public static object Thing() => thing;
///     public static int NumberOf(object o) => number;
///     public static string TextOf(object o) => text;
///     public static object ThingOf(object o) => thing;
///     public static void Take(float f) { number = (int)f; }
///     public static void TakeDouble(double d) { number = (int)d; }
/// }
/// public static class Native.Lists {
///     public static int AddToNewList() => new ArrayList().Add(null);
/// }
/// ```
fn first_use_assembly(name: &str) -> Vec<u8> {
    let mut module = Module::new(name, ModuleKind::Dll, TargetRuntime::NetFramework);
    let object = module.corlib_type(SystemType::Object).unwrap();
    let object_constructor = module
        .import_corlib_method(
            SystemType::Object,
            ".ctor",
            MethodSig::new_instance(TypeSig::VOID, vec![]),
        )
        .unwrap();
    let static_class = TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed;
    for index in 0..LAZY_CLASSES {
        let lazy = module.add_type(TypeDef::new(
            static_class,
            "Native",
            format!("Lazy{index}"),
            Some(object.clone()),
        ));
        let field = |name: &str, ty: TypeSig| {
            lazy.add_field(Field::new(
                FieldFlags::Private | FieldFlags::Static,
                name,
                FieldSig { ty },
            ))
        };
        let number = field("number", TypeSig::INT32);
        let fraction = field("fraction", TypeSig::FLOAT64);
        let text = field("text", TypeSig::STRING);
        let thing = field("thing", TypeSig::OBJECT);
        lazy.add_method(Method::new_cctor().with_body(Emitter::build(|e| {
            e.ldc_i4(7).stsfld(number.clone());
            e.ldc_r8(3.5).stsfld(fraction.clone());
            e.ldstr("lazy").stsfld(text.clone());
            e.newobj(object_constructor.clone()).stsfld(thing.clone());
            e.ret();
        })));
        let getter =
            |name: &str, parameters: Vec<TypeSig>, of: &hao::dotnet::entries::Entry<Field>| {
                let returned = of.get().signature.ty.clone();
                lazy.add_method(
                    Method::public_static(name, MethodSig::new_static(returned, parameters))
                        .with_body(Emitter::build(|e| {
                            e.ldsfld(of.clone()).ret();
                        })),
                );
            };
        getter("Number", vec![], &number);
        getter("Fraction", vec![], &fraction);
        getter("Text", vec![], &text);
        getter("Thing", vec![], &thing);
        getter("NumberOf", vec![TypeSig::OBJECT], &number);
        getter("TextOf", vec![TypeSig::OBJECT], &text);
        getter("ThingOf", vec![TypeSig::OBJECT], &thing);
        for (name, parameter) in [("Take", TypeSig::FLOAT32), ("TakeDouble", TypeSig::FLOAT64)] {
            lazy.add_method(
                Method::public_static(name, MethodSig::new_static(TypeSig::VOID, vec![parameter]))
                    .with_body(Emitter::build(|e| {
                        e.ldarg(0).op(OpCode::Conv_I4).stsfld(number.clone()).ret();
                    })),
            );
        }
    }
    let lists = module.add_type(TypeDef::new(static_class, "Native", "Lists", Some(object)));
    let new_list = module
        .import_well_known_method(ArrayListMethod::New)
        .unwrap();
    let add = module
        .import_well_known_method(ArrayListMethod::Add)
        .unwrap();
    lists.add_method(
        Method::public_static(
            "AddToNewList",
            MethodSig::new_static(TypeSig::INT32, vec![]),
        )
        .with_body(Emitter::build(|e| {
            e.newobj(new_list).ldnull().callvirt(add).ret();
        })),
    );
    module.write().unwrap()
}

/// Runs the test `test` again in a process of its own, `rounds` times, with
/// `variable` set so that it takes its in-child branch. A crash of the
/// runtime ends only that process, and one that is still running after a
/// minute is killed; both are reported here with the start of what the
/// process printed.
fn run_in_child_processes(test: &str, variable: &str, rounds: usize) {
    use std::{
        io::Read,
        process::{Command, Stdio},
        time::{Duration, Instant},
    };

    for round in 0..rounds {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test, "--nocapture"])
            .env(variable, "1")
            // A crash is reported through the exit status alone.
            .env("MONO_CRASH_NOFILE", "1")
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // Read as it comes, so a long crash report does not fill the pipe.
        let mut stderr = child.stderr.take().unwrap();
        let printed = std::thread::spawn(move || {
            let mut printed = Vec::new();
            let _ = stderr.read_to_end(&mut printed);
            String::from_utf8_lossy(&printed).into_owned()
        });
        let deadline = Instant::now() + Duration::from_secs(60);
        let status = loop {
            match child.try_wait().unwrap() {
                Some(status) => break Some(status),
                None if Instant::now() >= deadline => {
                    child.kill().unwrap();
                    child.wait().unwrap();
                    break None;
                }
                None => std::thread::sleep(Duration::from_millis(20)),
            }
        };
        let printed = printed.join().unwrap();
        let start = printed.lines().take(6).collect::<Vec<_>>().join("\n");
        match status {
            Some(status) => assert!(
                status.success(),
                "round {round} failed ({status:?}):\n{start}"
            ),
            None => panic!("round {round} was still running after a minute:\n{start}"),
        }
    }
}

/// A method called by its code pointer runs as managed code does: the first
/// call of each class's method runs the class's static constructor, which
/// takes Mono's type initialisation lock. Every direct route is used on a
/// class no call has touched, on the thread that started Mono and on a
/// thread attached later.
#[test]
fn a_direct_call_may_be_the_first_use_of_its_class() {
    use hao_runtime::{HandleCallArgument, HandleCallResult, HandleCallResultKind};

    const IN_CHILD: &str = "HAO_MONO_FIRST_USE_CHILD";
    const TEST: &str = "a_direct_call_may_be_the_first_use_of_its_class";
    if std::env::var_os(IN_CHILD).is_none() {
        run_in_child_processes(TEST, IN_CHILD, 3);
        return;
    }
    let Some(runtime) = mono() else { return };
    runtime
        .load_assembly_bytes("MonoFirstUse", &first_use_assembly("MonoFirstUse"))
        .unwrap();

    /// Calls a method of each of six classes, `first_class` on, each by a
    /// different route.
    fn first_uses(runtime: &Runtime, first_class: usize) {
        let entry = |class: usize, method: &str| {
            let type_name = format!("Native.Lazy{}", first_class + class);
            runtime
                .method_pointer("MonoFirstUse", &type_name, method)
                .unwrap() as usize
        };
        // SAFETY: each pointer is called with its method's arguments.
        unsafe {
            assert_eq!(runtime.invoke(entry(0, "Number"), &[]).unwrap(), 7);
            assert_eq!(
                runtime.try_call_f64(entry(1, "Fraction"), &[]).unwrap(),
                3.5
            );
            let text = runtime.call_returning_string(entry(2, "Text"), &[]);
            assert_eq!(text.unwrap().as_deref(), Some("lazy"));
            let thing = runtime
                .call_returning_handle(entry(3, "Thing"), &[])
                .unwrap();
            assert!(!thing.is_null());
            let number = runtime.call_with_handles(
                entry(4, "NumberOf"),
                &[HandleCallArgument::Handle(&thing)],
                HandleCallResultKind::Integer,
            );
            assert!(matches!(number, Ok(HandleCallResult::Integer(7))));
            runtime
                .try_call_void_f32(entry(5, "Take"), &[], 9.0)
                .unwrap();
            // The class is initialised now; its other routes run as well.
            assert_eq!(
                runtime.try_call_integers(entry(5, "Number"), &[]).unwrap(),
                9
            );
            runtime
                .try_call_void_f64(entry(5, "TakeDouble"), &[], 11.0)
                .unwrap();
            let number: i32 = runtime.call(entry(5, "Number"), ()).unwrap();
            assert_eq!(number, 11);
            let number = runtime.call_on_handle(entry(4, "NumberOf"), &thing, &[]);
            assert_eq!(number.unwrap(), 7);
            let text = runtime.call_on_handle_returning_string(entry(3, "TextOf"), &thing, &[]);
            assert_eq!(text.unwrap().as_deref(), Some("lazy"));
            let same = runtime
                .call_on_handle_returning_handle(entry(3, "ThingOf"), &thing, &[])
                .unwrap();
            assert!(thing.is_same_object(&same).unwrap());
        }
    }

    // The reported case: a first `new ArrayList()` behind a code pointer.
    let add_to_new_list = runtime
        .method_pointer("MonoFirstUse", "Native.Lists", "AddToNewList")
        .unwrap() as usize;
    assert_eq!(unsafe { runtime.invoke(add_to_new_list, &[]) }.unwrap(), 0);

    first_uses(&runtime, 0);
    let attached_later = runtime.clone();
    std::thread::spawn(move || first_uses(&attached_later, 6))
        .join()
        .unwrap();
}

/// ```csharp
/// public static unsafe class Native.Calls {
///     // A call with the managed calling convention: no transition.
///     public static void Into(nint function, nint context) => ((delegate*<nint, void>)function)(context);
///     public static void Collect() => GC.Collect();
/// }
/// ```
fn calls_assembly(name: &str) -> Vec<u8> {
    let mut module = Module::new(name, ModuleKind::Dll, TargetRuntime::NetFramework);
    let object = module.corlib_type(SystemType::Object).unwrap();
    let collect = module.import_well_known_method(GcMethod::Collect).unwrap();
    let calls = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
        "Native",
        "Calls",
        Some(object),
    ));
    calls.add_method(
        Method::public_static(
            "Into",
            MethodSig::new_static(
                TypeSig::VOID,
                vec![TypeSig::NATIVE_INT, TypeSig::NATIVE_INT],
            ),
        )
        .with_body(Emitter::build(|e| {
            e.ldarg(1).ldarg(0);
            e.calli(MethodSig::new_static(
                TypeSig::VOID,
                vec![TypeSig::NATIVE_INT],
            ));
            e.ret();
        })),
    );
    calls.add_method(
        Method::public_static("Collect", MethodSig::new_static(TypeSig::VOID, vec![])).with_body(
            Emitter::build(|e| {
                e.call(collect).ret();
            }),
        ),
    );
    module.write().unwrap()
}

/// What [`wait_for_a_collection`] is given.
struct CollectionWait {
    runtime: Runtime,
    collect: usize,
    collected: AtomicBool,
}

/// Called by managed code with no transition, so the thread is GC-unsafe
/// here, as it is in a hook's detour: starts a collection on another thread
/// and waits for it. The collection waits for this thread, unless the wait
/// is in a GC-safe region.
extern "C" fn wait_for_a_collection(context: usize) {
    // SAFETY: the `CollectionWait` the test passed, alive until this returns.
    let wait = unsafe { &*(context as *const CollectionWait) };
    let (runtime, collect) = (wait.runtime.clone(), wait.collect);
    let collector = std::thread::spawn(move || {
        // SAFETY: `Native.Calls::Collect()`.
        unsafe { runtime.invoke(collect, &[]) }.map(drop)
    });
    let joined = wait.runtime.in_gc_safe_region(|| collector.join());
    joined.unwrap().unwrap().unwrap();
    // The region is left: the thread runs managed code again, and waits in
    // one more region inside the first's place.
    let nested = wait
        .runtime
        .in_gc_safe_region(|| wait.runtime.in_gc_safe_region(|| 5).unwrap());
    assert_eq!(nested.unwrap(), 5);
    wait.collected.store(true, Ordering::SeqCst);
}

/// A thread the crate attached and that then waits outside the runtime is
/// GC-safe, as the thread that started Mono is: a collection on another
/// thread does not wait for it. The two would wait for each other for good,
/// so the test runs in a process that is given a minute.
#[test]
fn an_attached_thread_that_waits_does_not_hold_up_a_collection() {
    const IN_CHILD: &str = "HAO_MONO_ATTACHED_WAIT_CHILD";
    const TEST: &str = "an_attached_thread_that_waits_does_not_hold_up_a_collection";
    if std::env::var_os(IN_CHILD).is_none() {
        run_in_child_processes(TEST, IN_CHILD, 3);
        return;
    }
    let Some(runtime) = mono() else { return };
    runtime
        .load_assembly_bytes("MonoWaits", &calls_assembly("MonoWaits"))
        .unwrap();
    let collect = runtime
        .method_pointer("MonoWaits", "Native.Calls", "Collect")
        .unwrap() as usize;
    // One thread that has only been attached, one that has also made a call.
    for calls_first in [false, true] {
        let (attached, is_attached) = std::sync::mpsc::channel();
        let (release, released) = std::sync::mpsc::channel::<()>();
        let waiting = runtime.clone();
        let waiter = std::thread::spawn(move || {
            waiting.attach_thread();
            if calls_first {
                // SAFETY: `Native.Calls::Collect()`.
                unsafe { waiting.invoke(collect, &[]) }.unwrap();
            }
            attached.send(()).unwrap();
            released.recv().unwrap();
            // It can still run managed code.
            unsafe { waiting.invoke(collect, &[]) }.unwrap();
        });
        is_attached.recv().unwrap();
        // SAFETY: as above.
        unsafe { runtime.invoke(collect, &[]) }.unwrap();
        release.send(()).unwrap();
        waiter.join().unwrap();
    }
}

/// Loading, looking up, compiling and allocating can wait for one of the
/// runtime's locks, where Mono aborts on a thread that is GC-safe. Several threads
/// do it at once, each attached by its first call, one of them the thread
/// that started Mono.
#[test]
fn threads_look_up_and_compile_methods_at_the_same_time() {
    const IN_CHILD: &str = "HAO_MONO_CONTENTION_CHILD";
    const TEST: &str = "threads_look_up_and_compile_methods_at_the_same_time";
    if std::env::var_os(IN_CHILD).is_none() {
        run_in_child_processes(TEST, IN_CHILD, 10);
        return;
    }
    let Some(runtime) = mono() else { return };
    let start = std::sync::Barrier::new(6);
    let use_the_runtime = |thread: usize| {
        let assembly = format!("MonoContended{thread}");
        let image = first_use_assembly(&assembly);
        start.wait();
        runtime.load_assembly_bytes(&assembly, &image).unwrap();
        // Makes a class of every type in the assembly.
        let types = runtime.type_names(&assembly).unwrap();
        assert_eq!(types.len(), LAZY_CLASSES + 1);
        for class in 0..LAZY_CLASSES {
            let type_name = format!("Native.Lazy{class}");
            for method in ["Number", "Fraction", "Text", "Thing", "NumberOf", "Take"] {
                runtime
                    .method_pointer(&assembly, &type_name, method)
                    .unwrap();
            }
            let text = runtime.new_managed_string(&type_name).unwrap();
            assert!(!text.is_null());
            let number = runtime
                .method_pointer(&assembly, &type_name, "Number")
                .unwrap();
            // SAFETY: `static int Number()`.
            assert_eq!(unsafe { runtime.invoke(number as usize, &[]) }.unwrap(), 7);
        }
    };
    std::thread::scope(|scope| {
        for thread in 1..6 {
            let use_the_runtime = &use_the_runtime;
            scope.spawn(move || use_the_runtime(thread));
        }
        use_the_runtime(0);
    });
}

/// Native code that managed code called without a transition waits for a
/// thread that collects. Outside a GC-safe region the two wait for each
/// other for good, so the test runs in a process that is given a minute.
#[test]
fn a_wait_in_a_gc_safe_region_does_not_hold_up_a_collection() {
    const IN_CHILD: &str = "HAO_MONO_GC_SAFE_REGION_CHILD";
    const TEST: &str = "a_wait_in_a_gc_safe_region_does_not_hold_up_a_collection";
    if std::env::var_os(IN_CHILD).is_none() {
        run_in_child_processes(TEST, IN_CHILD, 3);
        return;
    }
    let Some(runtime) = mono() else { return };
    runtime
        .load_assembly_bytes("MonoCalls", &calls_assembly("MonoCalls"))
        .unwrap();
    let entry = |method: &str| {
        runtime
            .method_pointer("MonoCalls", "Native.Calls", method)
            .unwrap() as usize
    };

    // A host thread at rest is GC-safe already: the closure just runs, and
    // a collection on another thread does not wait for this one.
    let collect = entry("Collect");
    let other = runtime.clone();
    let collector = std::thread::spawn(move || unsafe { other.invoke(collect, &[]) }.map(drop));
    collector.join().unwrap().unwrap();
    assert_eq!(runtime.in_gc_safe_region(|| 3).unwrap(), 3);

    let wait = CollectionWait {
        runtime: runtime.clone(),
        collect,
        collected: AtomicBool::new(false),
    };
    let arguments = [
        wait_for_a_collection as *const () as u64,
        &wait as *const CollectionWait as u64,
    ];
    // SAFETY: `Native.Calls::Into(nint, nint)`, with a function taking the
    // second argument.
    unsafe { runtime.invoke(entry("Into"), &arguments) }.unwrap();
    assert!(wait.collected.load(Ordering::SeqCst));

    // A panic in the closure comes out of `in_gc_safe_region`.
    let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        runtime.in_gc_safe_region(|| panic!("dropped it"))
    }));
    assert_eq!(
        panicked.unwrap_err().downcast_ref::<&str>(),
        Some(&"dropped it")
    );
}
