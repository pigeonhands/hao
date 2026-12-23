#![cfg(all(feature = "coreclr", target_arch = "x86_64"))]

//! `Runtime::managed_detour`: a hook made with the hooking crate at the
//! address of a method's code, whose callback runs outside managed code.
//! Structs of every layout go through it and back, a collection it makes
//! keeps every reference up the stack, and exceptions go both ways. Passes
//! without running anything where .NET is not installed.

mod common;

use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

use common::declared_structs::{declare_struct, declared_structs};
use hao::{
    dotnet::{
        entries::{
            well_known::{ObjectMethod, StringMethod, SystemType},
            Entry, Method, TypeDef, TypeDefOrRef,
        },
        il::{Emitter, MemberToken, OpCode},
        md::streams::tables_stream::{MethodFlags, MethodImplFlags, TypeAttributes},
        module::{ModuleKind, TargetRuntime},
        signature::{MethodSig, TypeSig},
    },
    Module,
};
use hao_runtime::{
    hook::{CallOutcome, HookedCall, KeptCode},
    jit, ClrObject, ObjectHandle, Original, OriginalArgument, OriginalOutcome, OriginalResult,
    Runtime,
};
use hooking::Hook;
use native::{DataModel, Struct, Type, Value};

const DOTNET_9: TargetRuntime = TargetRuntime::NetCoreImplementation(9);

fn runtime() -> Option<&'static Runtime> {
    static RUNTIME: OnceLock<Option<Runtime>> = OnceLock::new();
    let runtime = RUNTIME.get_or_init(|| {
        hao_runtime::find_dotnet_root()?;
        Some(Runtime::coreclr().unwrap())
    });
    if runtime.is_none() {
        eprintln!("skipping: .NET is not installed");
    }
    runtime.as_ref()
}

struct Hooked {
    hook: Hook<'static>,
    _kept: KeptCode,
}

impl Hooked {
    fn remove(mut self) {
        // SAFETY: no thread is in the patched bytes.
        unsafe { self.hook.remove_hook() }.unwrap();
    }
}

/// Hooks the static method `type_name::method`.
fn hook(
    runtime: &Runtime,
    (assembly, type_name, method): (&str, &str, &str),
    callback: impl Fn(&mut HookedCall<'_>) -> CallOutcome + Send + Sync + 'static,
) -> Hooked {
    let entry = runtime.method_pointer(assembly, type_name, method).unwrap() as usize;
    hook_entry(runtime, entry, callback)
}

/// Hooks the method with the entry point `entry`.
fn hook_entry(
    runtime: &Runtime,
    entry: usize,
    callback: impl Fn(&mut HookedCall<'_>) -> CallOutcome + Send + Sync + 'static,
) -> Hooked {
    // SAFETY: a method's entry point.
    let code = || unsafe { jit::resolve_jit_body(entry) }.unwrap();
    let kept = runtime.keep_compiled_code(code()).unwrap();
    let code = code();
    let detour = runtime.managed_detour(code, callback).unwrap();
    let target = NonNull::new(code as *mut c_void).unwrap();
    // SAFETY: the detour was made for the method with that code.
    unsafe {
        let mut hook = Hook::create(target, detour.entry()).unwrap();
        detour.set_original(hook.original_function());
        hook.apply_hook().unwrap();
        Hooked { hook, _kept: kept }
    }
}

fn never_inlined(ty: &Entry<TypeDef>, mut method: Method) -> Entry<Method> {
    method.impl_flags |= MethodImplFlags::NoInlining;
    ty.add_method(method)
}

/// Fills in a value of the type at `at` with bytes that name their offset:
/// an object is `object`, and a `bool` is true.
fn fill(ty: &Type, bytes: &mut [u8], at: usize, object: usize, holds_objects: bool) {
    match ty {
        Type::Struct(structure) => {
            let layout = structure.layout(DataModel::host());
            for (field, offset) in structure.fields().iter().zip(layout.offsets.iter()) {
                fill(field, bytes, at + offset, object, holds_objects);
            }
        }
        Type::Pointer if holds_objects => {
            bytes[at..at + 8].copy_from_slice(&object.to_ne_bytes());
        }
        ty => {
            let size = ty.size();
            for (index, byte) in bytes[at..at + size].iter_mut().enumerate() {
                *byte = (at + index + 1) as u8;
            }
        }
    }
}

/// Fails unless both hold the same in every field.
fn assert_same_fields(what: &str, ty: &Type, one: &[u8], other: &[u8], at: usize) {
    if let Type::Struct(structure) = ty {
        let layout = structure.layout(DataModel::host());
        for (field, offset) in structure.fields().iter().zip(layout.offsets.iter()) {
            assert_same_fields(what, field, one, other, at + offset);
        }
        return;
    }
    let range = at..at + ty.size();
    assert_eq!(
        one[range.clone()],
        other[range.clone()],
        "{what}: {ty} at {range:?}"
    );
}

/// What a hooked method is a method of. One that returns a struct through a
/// hidden pointer takes the pointer after `this`, and before every argument
/// of a static method.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Of {
    Type,
    Object,
    Struct,
}

const EACH: [Of; 3] = [Of::Type, Of::Object, Of::Struct];

/// For each struct `S`, with room for others in registers and on the stack,
/// a static method, one of an object and one of a struct:
/// ```csharp
/// [NoInlining] S Echo(object before, S value, int after, double last) => value;
/// static void Drive(S* value, S* result) => *result = Echo("before", *value, 5, 1.5);
/// ```
/// and `static object Literal() => "literal"`, which the runtime never moves.
#[test]
fn a_struct_of_any_layout_goes_through_and_comes_back() {
    let Some(runtime) = runtime() else { return };
    let mut declared = declared_structs("Echoed", DOTNET_9, true);
    let structs: Vec<(String, TypeSig)> = declared
        .methods
        .iter()
        .filter_map(|method| {
            let method = method.get();
            let name = method.name.strip_prefix("Take")?;
            Some((name.to_owned(), method.signature.params[0].clone()))
        })
        .collect();
    let module = &mut declared.module;
    let echoes = module.add_static_class("Echoed", "Echoes").unwrap();
    let object = module.corlib_type(SystemType::Object).unwrap();
    let object_constructor = module.import_well_known_method(ObjectMethod::Ctor).unwrap();
    let of_object = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "Echoed",
        "OfObject",
        Some(object),
    ));
    let constructor =
        of_object.add_method(Method::new_ctor(vec![]).with_body(Emitter::build(|e| {
            e.ldarg(0).call(object_constructor).ret();
        })));
    let of_struct = declare_struct(
        module,
        "OfStruct",
        TypeAttributes::SequentialLayout,
        (0, 0),
        &[(TypeSig::INT64, None)],
    );
    let struct_type = TypeSig::ValueType(TypeDefOrRef::TypeDef(of_struct.clone()));
    for (name, ty) in &structs {
        let token = MemberToken::for_type(ty);
        for of in EACH {
            let params = vec![
                TypeSig::OBJECT,
                ty.clone(),
                TypeSig::INT32,
                TypeSig::FLOAT64,
            ];
            let instance = |params| {
                Method::new(
                    MethodFlags::Public | MethodFlags::HideBySig,
                    format!("Echo{name}"),
                    MethodSig::new_instance(ty.clone(), params),
                )
            };
            let (declaring, method, value) = match of {
                Of::Type => {
                    let signature = MethodSig::new_static(ty.clone(), params);
                    let method = Method::public_static(format!("Echo{name}"), signature);
                    (&echoes, method, 1)
                }
                Of::Object => (&of_object, instance(params), 2),
                Of::Struct => (&of_struct, instance(params), 2),
            };
            let echo = never_inlined(
                declaring,
                method.with_body(Emitter::build(|e| {
                    // Long enough for the hook's jump, whatever `S` is.
                    let copy = e.declare_local(ty.clone());
                    e.ldarg(value).stloc(copy).ldloc(copy).ret();
                })),
            );
            never_inlined(
                &echoes,
                Method::public_static(
                    format!("Drive{of:?}{name}"),
                    MethodSig::new_static(TypeSig::VOID, vec![TypeSig::NATIVE_INT; 2]),
                )
                .with_body(Emitter::build(|e| {
                    let this = e.declare_local(struct_type.clone());
                    e.ldarg(1);
                    match of {
                        Of::Type => {}
                        Of::Object => {
                            e.newobj(constructor.clone());
                        }
                        Of::Struct => {
                            e.ldloca(this);
                        }
                    }
                    e.ldstr("before").ldarg(0).ldobj(token.clone());
                    e.ldc_i4(5).ldc_r8(1.5).call(echo.clone());
                    e.stobj(token.clone()).ret();
                })),
            );
        }
    }
    never_inlined(
        &echoes,
        Method::public_static(
            "Literal",
            MethodSig::new_static(TypeSig::NATIVE_INT, vec![]),
        )
        .with_body(Emitter::build(|e| {
            e.ldstr("literal").op(OpCode::Conv_I).ret();
        })),
    );
    runtime.load_module(&declared.module).unwrap();
    let entry = |name: &str| {
        runtime
            .method_pointer("Echoed", "Echoed.Echoes", name)
            .unwrap() as usize
    };
    let echo_entry = |of: Of, name: &str| {
        let type_name = match of {
            Of::Type => "Echoed.Echoes",
            Of::Object => "Echoed.OfObject",
            Of::Struct => "Echoed.OfStruct",
        };
        let method = format!("Echo{name}");
        runtime
            .find_method_from_loaded("Echoed", type_name, &method, 4)
            .unwrap() as usize
    };
    // SAFETY: it takes nothing.
    let literal = unsafe { runtime.invoke(entry("Literal"), &[]) }.unwrap() as usize;

    for (name, of) in structs
        .iter()
        .flat_map(|(name, _)| EACH.map(|of| (name, of)))
    {
        let echo = echo_entry(of, name);
        let what = format!("{of:?} {name}");
        let first = usize::from(of != Of::Type);
        let ty = runtime.native_signature(echo).unwrap().ret().clone();
        let holds_objects = ["LongAndObject", "Scattered", "AroundStruct", "PackIgnored"]
            .contains(&name.as_str())
            || name.starts_with("ExplicitObject");
        let mut value = vec![0u8; ty.size()];
        fill(&ty, &mut value, 0, literal, holds_objects);
        if name == "Small" || name.starts_with("Optional") {
            value[0] = 1; // a `bool`
        }

        // How the callback answers: 0 resumes, 1 returns what the original
        // did, 2 returns the value it read.
        let answer = Arc::new(AtomicUsize::new(0));
        let runs = Arc::new(AtomicUsize::new(0));
        let hooked = hook_entry(runtime, echo, {
            let (answer, runs) = (answer.clone(), runs.clone());
            let (name, ty, value) = (what.clone(), ty.clone(), value.clone());
            move |call| {
                assert_eq!(call.is_object(0), of != Of::Struct, "{name}");
                assert!(call.is_object(first), "{name}");
                let Value::Struct(seen) = call.argument(first + 1) else {
                    panic!("{name} isn't a struct");
                };
                assert_same_fields(&name, &ty, seen.bytes(), &value, 0);
                assert_eq!(call.argument(first + 2), Value::I32(5), "{name}");
                assert_eq!(call.argument(first + 3), Value::F64(1.5), "{name}");
                runs.fetch_add(1, Ordering::Relaxed);
                match answer.load(Ordering::Relaxed) {
                    0 => CallOutcome::Resume,
                    1 => {
                        let returned = call.call_original().unwrap();
                        let OriginalOutcome::Returned(OriginalResult::Value(Value::Struct(back))) =
                            returned
                        else {
                            panic!("{name}: {returned:?}");
                        };
                        assert_same_fields(&name, &ty, back.bytes(), &value, 0);
                        CallOutcome::ReturnOriginal
                    }
                    _ => CallOutcome::Return(Value::Struct(seen)),
                }
            }
        });
        // A struct with an object in it can't be given as bytes.
        let answers = if holds_objects { 2 } else { 3 };
        for how in 0..answers {
            answer.store(how, Ordering::Relaxed);
            let mut result = vec![0u8; value.len()];
            let arguments = [value.as_ptr() as u64, result.as_mut_ptr() as u64];
            // SAFETY: both have room for the struct.
            unsafe { runtime.invoke(entry(&format!("Drive{of:?}{name}")), &arguments) }.unwrap();
            assert_same_fields(&what, &ty, &result, &value, 0);
            assert_eq!(runs.load(Ordering::Relaxed), how + 1, "{what}: a panic");
        }
        hooked.remove();
    }
}

const WORK: &str = "Collected.Work";

/// ```csharp
/// public struct Named { public string Name; public long Number; }
/// public static class Collected.Work {
///     public static void Garbage(int count) { while (count-- > 0) _ = new byte[1024]; }
///     // Moves or frees every young object, and writes over where they were.
///     public static void Shake() { Garbage(512); GC.Collect(2, Forced, true, true); Garbage(512); }
///     public static string Made() => string.Concat("made", "-5");
///
///     [NoInlining] public static string Hooked(string s, Named n, ref string r) => s;
///     [NoInlining] public static int Throws(int x) { if (x > 0) throw new Exception("boom"); return 7; }
///
///     // A bit for each string that is still right: the local (1), what the
///     // hooked method returned (2), the struct's (4), and the ref's (8). 16 if
///     // the local moved.
///     public static int CallHooked();
///     // What `Throws` returns, or -1 for an exception.
///     public static int CallThrows(int x);
/// }
/// ```
fn work_assembly() -> Module {
    let mut module = Module::new("Collected", ModuleKind::Dll, DOTNET_9);
    let concat = module
        .import_well_known_method(StringMethod::Concat2)
        .unwrap();
    let equals = module
        .import_well_known_method(StringMethod::OpEquality)
        .unwrap();
    let byte = module.corlib_type(SystemType::Byte).unwrap();
    let exception = module.corlib_type(SystemType::Exception).unwrap();
    let new_exception = module
        .import_corlib_method(
            SystemType::Exception,
            ".ctor",
            MethodSig::new_instance(TypeSig::VOID, vec![TypeSig::STRING]),
        )
        .unwrap();
    let mode = module.corlib_type(SystemType::GCCollectionMode).unwrap();
    let collect = module
        .import_corlib_method(
            SystemType::GC,
            "Collect",
            MethodSig::new_static(
                TypeSig::VOID,
                vec![
                    TypeSig::INT32,
                    TypeSig::ValueType(mode),
                    TypeSig::BOOL,
                    TypeSig::BOOL,
                ],
            ),
        )
        .unwrap();
    let named = declare_struct(
        &mut module,
        "Named",
        TypeAttributes::SequentialLayout,
        (0, 0),
        &[(TypeSig::STRING, None), (TypeSig::INT64, None)],
    );
    let field = |index: usize| MemberToken::Field(named.get().fields[index].clone());
    let (name_field, number_field) = (field(0), field(1));
    let named = common::declared_structs::by_value(&named);
    let ty = module.add_static_class("Collected", "Work").unwrap();
    let add = |name: &str, returns: TypeSig, params: Vec<TypeSig>, body: &dyn Fn(&mut Emitter)| {
        never_inlined(
            &ty,
            Method::public_static(name, MethodSig::new_static(returns, params))
                .with_body(Emitter::build(|e| body(e))),
        )
    };
    let garbage = add("Garbage", TypeSig::VOID, vec![TypeSig::INT32], &|e| {
        let (top, end) = (e.label(), e.label());
        e.mark(top);
        e.ldarg(0).ldc_i4(0).branch(OpCode::Ble, end);
        e.new_array(byte.clone(), 1024).pop();
        e.ldarg(0).ldc_i4(1).op(OpCode::Sub).starg(0);
        e.branch(OpCode::Br, top);
        e.mark(end);
        e.ret();
    });
    add("Shake", TypeSig::VOID, vec![], &|e| {
        e.ldc_i4(512).call(garbage.clone());
        e.ldc_i4(2).ldc_i4(1).ldc_i4(1).ldc_i4(1);
        e.call(collect.clone());
        e.ldc_i4(512).call(garbage.clone()).ret();
    });
    add("Made", TypeSig::STRING, vec![], &|e| {
        e.ldstr("made").ldstr("-5").call(concat.clone()).ret();
    });
    let hooked = add(
        "Hooked",
        TypeSig::STRING,
        vec![
            TypeSig::STRING,
            named.clone(),
            TypeSig::ByRef(Box::new(TypeSig::STRING)),
        ],
        &|e| {
            let copy = e.declare_local(TypeSig::STRING);
            e.ldarg(0).stloc(copy).ldloc(copy).ret();
        },
    );
    let throws = add("Throws", TypeSig::INT32, vec![TypeSig::INT32], &|e| {
        e.ldarg(0).if_then(|e| {
            e.ldstr("boom").newobj(new_exception.clone()).throw();
        });
        e.ldc_i4(7).ret();
    });
    add("CallHooked", TypeSig::INT32, vec![], &|e| {
        let kept = e.declare_local(TypeSig::STRING);
        let before = e.declare_local(TypeSig::INT64);
        let value = e.declare_local(named.clone());
        let by_ref = e.declare_local(TypeSig::STRING);
        let returned = e.declare_local(TypeSig::STRING);
        let made = |e: &mut Emitter, name: &str| {
            e.ldstr(name).ldstr("-1").call(concat.clone());
        };
        e.ldc_i4(512).call(garbage.clone());
        made(e, "kept");
        e.stloc(kept);
        e.ldloc(kept).op(OpCode::Conv_U8).stloc(before);
        e.ldloca(value);
        made(e, "field");
        e.stfld(name_field.clone());
        e.ldloca(value).ldc_i8(9).stfld(number_field.clone());
        made(e, "ref");
        e.stloc(by_ref);
        made(e, "seen");
        e.ldloc(value).ldloca(by_ref).call(hooked.clone());
        e.stloc(returned);
        e.ldc_i4(0);
        for (local, expected, bit) in [
            (kept, "kept-1", 1),
            (returned, "seen-1", 2),
            (by_ref, "ref-1", 8),
        ] {
            e.ldloc(local).ldstr(expected).call(equals.clone());
            e.ldc_i4(bit).op(OpCode::Mul).op(OpCode::Add);
        }
        e.ldloca(value).ldfld(name_field.clone());
        e.ldstr("field-1").call(equals.clone());
        e.ldc_i4(4).op(OpCode::Mul).op(OpCode::Add);
        e.ldloc(kept).op(OpCode::Conv_U8).ldloc(before);
        e.op(OpCode::Ceq).ldc_i4(0).op(OpCode::Ceq);
        e.ldc_i4(16).op(OpCode::Mul).op(OpCode::Add).ret();
    });
    add("CallThrows", TypeSig::INT32, vec![TypeSig::INT32], &|e| {
        let result = e.declare_local(TypeSig::INT32);
        e.try_catch(
            exception.clone(),
            |e| {
                e.ldarg(0).call(throws.clone()).stloc(result);
            },
            |e| {
                e.pop().ldc_i4(-1).stloc(result);
            },
        );
        e.ldloc(result).ret();
    });
    module
}

/// The runtime with [`work_assembly`] loaded.
fn work() -> Option<&'static Runtime> {
    static LOADED: OnceLock<()> = OnceLock::new();
    let runtime = runtime()?;
    LOADED.get_or_init(|| runtime.load_module(&work_assembly()).unwrap());
    Some(runtime)
}

fn call(runtime: &Runtime, method: &str, arguments: &[u64]) -> i32 {
    let entry = runtime.method_pointer("Collected", WORK, method).unwrap() as usize;
    // SAFETY: the tests pass each method what it takes.
    unsafe { runtime.invoke(entry, arguments) }.unwrap() as i32
}

/// The tests that hook one of the same methods run one at a time.
fn one_at_a_time() -> std::sync::MutexGuard<'static, ()> {
    static RUNNING: std::sync::Mutex<()> = std::sync::Mutex::new(());
    RUNNING.lock().unwrap_or_else(|poison| poison.into_inner())
}

#[test]
fn a_collection_in_the_callback_keeps_every_reference() {
    let Some(runtime) = work() else { return };
    let _alone = one_at_a_time();
    const ALL_RIGHT_AND_MOVED: i32 = 1 | 2 | 4 | 8 | 16;
    let answer = Arc::new(AtomicUsize::new(0));
    let hooked = hook(runtime, ("Collected", WORK, "Hooked"), {
        let answer = answer.clone();
        let make = || -> ObjectHandle {
            let entry = runtime.method_pointer("Collected", WORK, "Made").unwrap() as usize;
            // SAFETY: it takes nothing, and returns an object.
            unsafe { runtime.call_returning_handle(entry, &[]) }.unwrap()
        };
        move |hooked| {
            call(runtime, "Shake", &[]);
            let outcome = match answer.load(Ordering::Relaxed) {
                0 => CallOutcome::Resume,
                1 => {
                    let returned = hooked.call_original().unwrap();
                    assert!(matches!(
                        returned,
                        OriginalOutcome::Returned(OriginalResult::Object(ref object))
                            if !object.is_null()
                    ));
                    CallOutcome::ReturnOriginal
                }
                2 => CallOutcome::Return(hooked.argument(0)),
                3 => CallOutcome::ReturnObject(make()),
                _ => {
                    hooked
                        .set_argument(0, &OriginalArgument::Object(&make()))
                        .unwrap();
                    CallOutcome::Resume
                }
            };
            call(runtime, "Shake", &[]);
            outcome
        }
    });
    for round in 0..20 {
        for how in 0..5 {
            answer.store(how, Ordering::Relaxed);
            // The last two give the caller "made-5" and not "seen-1".
            let expected = if how >= 3 {
                ALL_RIGHT_AND_MOVED & !2
            } else {
                ALL_RIGHT_AND_MOVED
            };
            assert_eq!(
                call(runtime, "CallHooked", &[]),
                expected,
                "answer {how}, round {round}"
            );
        }
    }
    hooked.remove();
    assert_eq!(call(runtime, "CallHooked", &[]) & 15, 15);
}

#[test]
fn a_typed_closure_takes_a_struct_with_an_object_in_it() {
    let Some(runtime) = work() else { return };
    let _alone = one_at_a_time();
    let hooked = runtime
        .hook_method(
            "Collected",
            WORK,
            "Hooked",
            |text: ClrObject,
             named: *mut c_void,
             by_ref: *mut c_void,
             original: Original<_, ClrObject>| {
                let runtime = self::runtime().unwrap();
                // SAFETY: the address of a copy of the struct.
                let (name, number) = unsafe { *named.cast::<(ClrObject, i64)>() };
                let name = runtime.read_managed_string(name).unwrap();
                assert_eq!((name.as_deref(), number), (Some("field-1"), 9));
                call(runtime, "Shake", &[]);
                let returned = original.call((text, named, by_ref));
                call(runtime, "Shake", &[]);
                returned
            },
        )
        .unwrap();
    for _ in 0..5 {
        assert_eq!(call(runtime, "CallHooked", &[]), 1 | 2 | 4 | 8 | 16);
    }
    hooked.remove().unwrap();
}

#[test]
fn an_exception_goes_to_the_caller_or_is_caught_by_the_callback() {
    let Some(runtime) = work() else { return };
    let _alone = one_at_a_time();
    let answer = Arc::new(AtomicUsize::new(0));
    let hooked = hook(runtime, ("Collected", WORK, "Throws"), {
        let answer = answer.clone();
        move |call| match answer.load(Ordering::Relaxed) {
            0 => CallOutcome::Resume,
            1 => match call.call_original().unwrap() {
                OriginalOutcome::Threw(caught) => {
                    assert_eq!(caught.type_name, "System.Exception");
                    assert_eq!(caught.message, "boom");
                    CallOutcome::Throw(caught)
                }
                OriginalOutcome::Returned(_) => CallOutcome::ReturnOriginal,
            },
            2 => {
                let _ = call.call_original().unwrap();
                CallOutcome::Return(Value::I32(40))
            }
            3 => {
                call.set_argument(0, &OriginalArgument::Value(Value::I32(0)))
                    .unwrap();
                CallOutcome::Resume
            }
            // Of the wrong type: the original runs.
            4 => CallOutcome::Return(Value::I64(40)),
            _ => panic!("a callback's bug"),
        }
    });
    for (how, thrown, returned) in [
        (0, -1, 7),
        (1, -1, 7),
        (2, 40, 40),
        (3, 7, 7),
        (4, -1, 7),
        (5, -1, 7),
    ] {
        answer.store(how, Ordering::Relaxed);
        assert_eq!(call(runtime, "CallThrows", &[1]), thrown, "answer {how}");
        assert_eq!(call(runtime, "CallThrows", &[0]), returned, "answer {how}");
    }
    hooked.remove();
}

#[test]
fn a_second_detour_goes_over_the_first() {
    let Some(runtime) = work() else { return };
    let _alone = one_at_a_time();
    let add = |amount: i32| {
        move |call: &mut HookedCall<'_>| match call.call_original().unwrap() {
            OriginalOutcome::Returned(OriginalResult::Value(Value::I32(result))) => {
                CallOutcome::Return(Value::I32(result * 10 + amount))
            }
            other => panic!("{other:?}"),
        }
    };
    let first = hook(runtime, ("Collected", WORK, "Throws"), add(1));
    let second = hook(runtime, ("Collected", WORK, "Throws"), add(2));
    assert_eq!(call(runtime, "CallThrows", &[0]), 712);
    second.remove();
    assert_eq!(call(runtime, "CallThrows", &[0]), 71);
    first.remove();
    assert_eq!(call(runtime, "CallThrows", &[0]), 7);
}

#[test]
fn what_cannot_be_put_in_an_argument_is_an_error() {
    let Some(runtime) = work() else { return };
    let _alone = one_at_a_time();
    let refusals = Arc::new(std::sync::Mutex::new(Vec::new()));
    let hooked = hook(runtime, ("Collected", WORK, "Hooked"), {
        let refusals = refusals.clone();
        move |call| {
            let mut refused = |index, value: &OriginalArgument<'_>| {
                let why = call.set_argument(index, value).unwrap_err().to_string();
                refusals.lock().unwrap().push(why);
            };
            refused(0, &OriginalArgument::Value(Value::I32(1)));
            let numbers = Struct::builder().fields([Type::Pointer, Type::I64]).build();
            let zeroed = [0u8; 16];
            // SAFETY: as many bytes as the struct has.
            let named = unsafe { Value::read(&numbers.into(), zeroed.as_ptr().cast()) };
            refused(1, &OriginalArgument::Value(named));
            CallOutcome::Resume
        }
    });
    assert_eq!(call(runtime, "CallHooked", &[]) & 15, 15);
    hooked.remove();
    let refusals = refusals.lock().unwrap();
    assert!(refusals[0].contains("argument 0"), "{refusals:?}");
    assert!(refusals[1].contains("it holds references"), "{refusals:?}");

    let nowhere =
        runtime.managed_detour(runtime as *const Runtime as usize, |_| CallOutcome::Resume);
    assert!(matches!(nowhere, Err(hao_runtime::Error::NotFound(_))));
}
