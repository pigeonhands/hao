#![cfg(all(feature = "coreclr", target_arch = "x86_64"))]

//! [`Runtime::call_with_handles`]: handles, integers and floats reach the
//! method in any order, each kind of result comes back, an exception is an
//! error, and all of it holds after the objects moved and from a raw detour's
//! cooperative mode once the shape is warmed.

use std::sync::{Mutex, OnceLock};

use hao::{
    dotnet::{
        entries::{
            well_known::{GcMethod, StringMethod, SystemType},
            Field, Method,
        },
        il::{Emitter, OpCode},
        md::streams::tables_stream::MethodImplFlags,
        module::{ModuleKind, TargetRuntime},
        signature::{FieldSig, MethodSig, TypeSig},
    },
    Module,
};
use hao_runtime::{
    Error, HandleCallArgument, HandleCallArgumentKind, HandleCallResult, HandleCallResultKind,
    ObjectHandle, Runtime, MAX_HANDLE_CALL_ARGUMENTS,
};

const ASSEMBLY: &str = "HandleArguments";
const TYPE: &str = "HandleArguments.Ops";

/// The parameter at `index` of `Weigh`: an object, a `long`, a `double`, a
/// `long`, and round again.
fn weigh_parameter(index: usize) -> TypeSig {
    match index % 4 {
        0 => TypeSig::OBJECT,
        2 => TypeSig::FLOAT64,
        _ => TypeSig::INT64,
    }
}

/// ```csharp
/// public static class HandleArguments.Ops {
///     public static object Kept;
///     static int Len(object o) => ((string)o).Length;
///
///     public static object Item() => string.Concat("item", "-7");
///     public static object Other() => string.Concat("other", "-3");
///     public static long Measure(object a, int n, object b, double d)
///         => (long)(Len(a) * 1000 + n * 10 + Len(b)) + (long)d;
///     public static double Scale(object a, int n, object b, double d) => (Len(a) + n + Len(b)) * d;
///     public static float Half(object a, int n, object b, double d)
///         => (float)((Len(a) + n + Len(b)) * d / 2);
///     public static string Join(object a, int n, object b, double d)
///         => string.Concat((string)a, ":", (string)b);
///     public static object Pick(object a, int n, object b, double d) => d > n ? b : a;
///     public static void Keep(object a, int n, object b, double d) { Kept = d > n ? b : a; }
///     public static object GetKept() => Kept;
///     public static long Fail(object a, int n, object b, double d)
///         => throw new InvalidOperationException("no handles today");
///     public static float AddSingle(float x, object a, float y) => x + y + Len(a);
///     // Sixteen parameters, an object, a long, a double and a long four times
///     // over; each counts (its length, its value) times its position from 1.
///     public static long Weigh(object p0, long p1, double p2, long p3, /* … */ long p15);
///     public static int IsNull(object o) => o == null ? 1 : 0;
///     public static void Collect(int count) { while (count-- > 0) GC.Collect(); }
///     public static void Garbage(int count) { while (count-- > 0) _ = new byte[1024]; }
///     public static void Compact() => GC.Collect(2, GCCollectionMode.Forced, true, true);
///     [NoInlining] public static int Detoured(object o, int x) => x + 1;   // long enough to patch
///     public static int CallDetoured(int x) => Detoured(string.Concat("seen", "-9"), x);
/// }
/// ```
fn assembly() -> Vec<u8> {
    let mut module = Module::new(
        ASSEMBLY,
        ModuleKind::Dll,
        TargetRuntime::NetCoreImplementation(9),
    );
    let concat = module
        .import_well_known_method(StringMethod::Concat2)
        .unwrap();
    let concat3 = module
        .import_well_known_method(StringMethod::Concat3)
        .unwrap();
    let length = module
        .import_well_known_method(StringMethod::GetLength)
        .unwrap();
    let collect = module.import_well_known_method(GcMethod::Collect).unwrap();
    let string = module.corlib_type(SystemType::String).unwrap();
    let byte = module.corlib_type(SystemType::Byte).unwrap();
    let collection_mode = module.corlib_type(SystemType::GCCollectionMode).unwrap();
    let collect_compacting = module
        .import_corlib_method(
            SystemType::GC,
            "Collect",
            MethodSig::new_static(
                TypeSig::VOID,
                vec![
                    TypeSig::INT32,
                    TypeSig::ValueType(collection_mode),
                    TypeSig::BOOL,
                    TypeSig::BOOL,
                ],
            ),
        )
        .unwrap();
    let new_invalid_operation = module
        .import_corlib_method(
            SystemType::InvalidOperationException,
            ".ctor",
            MethodSig::new_instance(TypeSig::VOID, vec![TypeSig::STRING]),
        )
        .unwrap();
    let ty = module.add_static_class(ASSEMBLY, "Ops").unwrap();
    let kept = ty.add_field(Field::public_static("Kept", FieldSig::new(TypeSig::OBJECT)));
    let add = |name: &str, returns: TypeSig, params: Vec<TypeSig>, body: &dyn Fn(&mut Emitter)| {
        ty.add_method(
            Method::public_static(name, MethodSig::new_static(returns, params))
                .with_body(Emitter::build(|e| body(e))),
        )
    };
    // Pushes the length of the string in argument `argument`.
    let len = |e: &mut Emitter, argument: u16| {
        e.ldarg(argument)
            .castclass(string.clone())
            .callvirt(length.clone());
    };
    let mixed = || {
        vec![
            TypeSig::OBJECT,
            TypeSig::INT32,
            TypeSig::OBJECT,
            TypeSig::FLOAT64,
        ]
    };
    // Pushes `Len(a) + n + Len(b)` of the `mixed` parameters.
    let total = |e: &mut Emitter| {
        len(e, 0);
        e.ldarg(1).op(OpCode::Add);
        len(e, 2);
        e.op(OpCode::Add);
    };
    // Pushes `d > n ? b : a` of the `mixed` parameters.
    let pick = |e: &mut Emitter| {
        e.ldarg(3).ldarg(1).op(OpCode::Conv_R8).op(OpCode::Cgt);
        e.if_else(
            |e| {
                e.ldarg(2);
            },
            |e| {
                e.ldarg(0);
            },
        );
    };

    add("Item", TypeSig::OBJECT, vec![], &|e| {
        e.ldstr("item").ldstr("-7").call(concat.clone()).ret();
    });
    add("Other", TypeSig::OBJECT, vec![], &|e| {
        e.ldstr("other").ldstr("-3").call(concat.clone()).ret();
    });
    add("Measure", TypeSig::INT64, mixed(), &|e| {
        len(e, 0);
        e.ldc_i4(1000).op(OpCode::Mul);
        e.ldarg(1).ldc_i4(10).op(OpCode::Mul).op(OpCode::Add);
        len(e, 2);
        e.op(OpCode::Add).op(OpCode::Conv_I8);
        e.ldarg(3).op(OpCode::Conv_I8).op(OpCode::Add).ret();
    });
    add("Scale", TypeSig::FLOAT64, mixed(), &|e| {
        total(e);
        e.op(OpCode::Conv_R8).ldarg(3).op(OpCode::Mul).ret();
    });
    add("Half", TypeSig::FLOAT32, mixed(), &|e| {
        total(e);
        e.op(OpCode::Conv_R8).ldarg(3).op(OpCode::Mul);
        e.ldc_r8(2.0).op(OpCode::Div).op(OpCode::Conv_R4).ret();
    });
    add("Join", TypeSig::STRING, mixed(), &|e| {
        e.ldarg(0).castclass(string.clone()).ldstr(":");
        e.ldarg(2).castclass(string.clone());
        e.call(concat3.clone()).ret();
    });
    add("Pick", TypeSig::OBJECT, mixed(), &|e| {
        pick(e);
        e.ret();
    });
    add("Keep", TypeSig::VOID, mixed(), &|e| {
        pick(e);
        e.stsfld(kept.clone()).ret();
    });
    add("GetKept", TypeSig::OBJECT, vec![], &|e| {
        e.ldsfld(kept.clone()).ret();
    });
    add("Fail", TypeSig::INT64, mixed(), &|e| {
        e.ldstr("no handles today")
            .newobj(new_invalid_operation.clone())
            .op(OpCode::Throw);
    });
    add(
        "AddSingle",
        TypeSig::FLOAT32,
        vec![TypeSig::FLOAT32, TypeSig::OBJECT, TypeSig::FLOAT32],
        &|e| {
            e.ldarg(0).ldarg(2).op(OpCode::Add);
            len(e, 1);
            e.op(OpCode::Conv_R4).op(OpCode::Add).ret();
        },
    );
    add(
        "Weigh",
        TypeSig::INT64,
        (0..MAX_HANDLE_CALL_ARGUMENTS)
            .map(weigh_parameter)
            .collect(),
        &|e| {
            e.ldc_i8(0);
            for index in 0..MAX_HANDLE_CALL_ARGUMENTS {
                if weigh_parameter(index) == TypeSig::OBJECT {
                    len(e, index as u16);
                } else {
                    e.ldarg(index as u16);
                }
                e.op(OpCode::Conv_I8);
                e.ldc_i8(index as i64 + 1).op(OpCode::Mul).op(OpCode::Add);
            }
            e.ret();
        },
    );
    add("IsNull", TypeSig::INT32, vec![TypeSig::OBJECT], &|e| {
        e.ldarg(0).ldnull().op(OpCode::Ceq).ret();
    });
    add("Collect", TypeSig::VOID, vec![TypeSig::INT32], &|e| {
        let (top, end) = (e.label(), e.label());
        e.mark(top);
        e.ldarg(0).ldc_i4(0).branch(OpCode::Ble, end);
        e.call(collect.clone());
        e.ldarg(0).ldc_i4(1).op(OpCode::Sub).starg(0);
        e.branch(OpCode::Br, top);
        e.mark(end);
        e.ret();
    });
    add("Garbage", TypeSig::VOID, vec![TypeSig::INT32], &|e| {
        let (top, end) = (e.label(), e.label());
        e.mark(top);
        e.ldarg(0).ldc_i4(0).branch(OpCode::Ble, end);
        e.new_array(byte.clone(), 1024).pop();
        e.ldarg(0).ldc_i4(1).op(OpCode::Sub).starg(0);
        e.branch(OpCode::Br, top);
        e.mark(end);
        e.ret();
    });
    add("Compact", TypeSig::VOID, vec![], &|e| {
        // generation 2, GCCollectionMode.Forced, blocking, compacting
        e.ldc_i4(2).ldc_i4(1).ldc_i4(1).ldc_i4(1);
        e.call(collect_compacting.clone()).ret();
    });
    let detoured = add(
        "Detoured",
        TypeSig::INT32,
        vec![TypeSig::OBJECT, TypeSig::INT32],
        &|e| {
            // x == (x / 7) * 7 + x % 7
            e.ldarg(1)
                .ldc_i4(7)
                .op(OpCode::Div)
                .ldc_i4(7)
                .op(OpCode::Mul);
            e.ldarg(1).ldc_i4(7).op(OpCode::Rem).op(OpCode::Add);
            e.ldc_i4(1).op(OpCode::Add).ret();
        },
    );
    detoured.get_mut().impl_flags |= MethodImplFlags::NoInlining;
    add("CallDetoured", TypeSig::INT32, vec![TypeSig::INT32], &|e| {
        e.ldstr("seen").ldstr("-9").call(concat.clone());
        e.ldarg(0).call(detoured.clone()).ret();
    });
    module.write().unwrap()
}

fn runtime() -> Option<&'static Runtime> {
    static RUNTIME: OnceLock<Option<Runtime>> = OnceLock::new();
    RUNTIME
        .get_or_init(|| {
            hao_runtime::find_dotnet_root()?;
            let runtime = Runtime::coreclr().unwrap();
            runtime.load_assembly_bytes(ASSEMBLY, &assembly()).unwrap();
            Some(runtime)
        })
        .as_ref()
}

fn entry(runtime: &Runtime, method: &str) -> usize {
    runtime.method_pointer(ASSEMBLY, TYPE, method).unwrap() as usize
}

/// A no-collection region is one per process, and a collection another test
/// induces would end it early.
static COLLECTOR: Mutex<()> = Mutex::new(());

fn collector() -> std::sync::MutexGuard<'static, ()> {
    COLLECTOR
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Collects, then collects again compacting the heap, which moves what
/// survives down over the space dead objects leave.
fn collect(runtime: &Runtime) {
    unsafe { runtime.invoke(entry(runtime, "Collect"), &[3]) }.unwrap();
    unsafe { runtime.invoke(entry(runtime, "Compact"), &[]) }.unwrap();
}

/// A handle to what the parameterless `method` returns, made after enough
/// dead arrays for a compacting collection to move the object over.
fn fresh(runtime: &Runtime, method: &str) -> ObjectHandle {
    unsafe { runtime.invoke(entry(runtime, "Garbage"), &[512]) }.unwrap();
    let made = unsafe {
        runtime.call_with_handles(entry(runtime, method), &[], HandleCallResultKind::Handle)
    };
    match made.unwrap() {
        HandleCallResult::Handle(handle) => handle,
        other => panic!("expected a handle, got {other:?}"),
    }
}

/// Where the handle's object is right now.
fn address_now(runtime: &Runtime, handle: &ObjectHandle) -> usize {
    assert!(runtime.suppress_gc(1 << 20).unwrap());
    let address = handle.target_address();
    runtime.resume_gc().unwrap();
    address.unwrap()
}

/// `(a, 4, b, 2.5)` for the methods taking an object, an int, an object and
/// a double.
fn mixed<'a>(a: &'a ObjectHandle, b: &'a ObjectHandle) -> [HandleCallArgument<'a>; 4] {
    [
        HandleCallArgument::Handle(a),
        HandleCallArgument::Integer(4),
        HandleCallArgument::Handle(b),
        HandleCallArgument::Float64(2.5),
    ]
}

fn call(
    runtime: &Runtime,
    method: &str,
    arguments: &[HandleCallArgument<'_>],
    result_kind: HandleCallResultKind,
) -> hao_runtime::Result<HandleCallResult> {
    // SAFETY: each test passes the arguments its method takes.
    unsafe { runtime.call_with_handles(entry(runtime, method), arguments, result_kind) }
}

/// The text of the string behind `handle`, read by managed code.
fn text_of(runtime: &Runtime, handle: &ObjectHandle) -> Option<String> {
    let colon = fresh(runtime, "Item");
    let joined = call(
        runtime,
        "Join",
        &mixed(handle, &colon),
        HandleCallResultKind::String,
    );
    match joined.unwrap() {
        HandleCallResult::String(text) => text.map(|text| text.replace(":item-7", "")),
        other => panic!("expected a string, got {other:?}"),
    }
}

#[test]
fn every_kind_of_result_comes_back_after_the_arguments_moved() {
    let Some(runtime) = runtime() else {
        eprintln!("skipping: .NET is not installed");
        return;
    };
    let _collector = collector();
    let (item, other) = (fresh(runtime, "Item"), fresh(runtime, "Other"));
    let before = (address_now(runtime, &item), address_now(runtime, &other));
    collect(runtime);
    let after = (address_now(runtime, &item), address_now(runtime, &other));
    eprintln!(
        "the arguments were at {before:#x?} and are at {after:#x?} after collecting ({})",
        if before == after {
            "not moved"
        } else {
            "moved"
        }
    );
    let arguments = mixed(&item, &other);

    // Len("item-7") * 1000 + 4 * 10 + Len("other-3") + (long)2.5
    let measured = call(
        runtime,
        "Measure",
        &arguments,
        HandleCallResultKind::Integer,
    );
    assert!(matches!(measured, Ok(HandleCallResult::Integer(6049))));
    // (6 + 4 + 7) * 2.5
    let scaled = call(runtime, "Scale", &arguments, HandleCallResultKind::Float64);
    assert!(matches!(scaled, Ok(HandleCallResult::Float64(value)) if value == 42.5));
    let halved = call(runtime, "Half", &arguments, HandleCallResultKind::Float32);
    assert!(matches!(halved, Ok(HandleCallResult::Float32(value)) if value == 21.25));
    let joined = call(runtime, "Join", &arguments, HandleCallResultKind::String);
    match joined.unwrap() {
        HandleCallResult::String(text) => assert_eq!(text.as_deref(), Some("item-7:other-3")),
        other => panic!("expected a string, got {other:?}"),
    }
    // 2.5 > 4 is false: the first object.
    let picked = call(runtime, "Pick", &arguments, HandleCallResultKind::Handle);
    let HandleCallResult::Handle(picked) = picked.unwrap() else {
        panic!("expected a handle");
    };
    assert!(!picked.is_null());
    assert_ne!(picked.as_raw(), item.as_raw());
    assert_eq!(text_of(runtime, &picked).as_deref(), Some("item-7"));

    // 9.0 > 4: the second object, kept in a static field.
    let mut second = mixed(&item, &other);
    second[3] = HandleCallArgument::Float64(9.0);
    let kept = call(runtime, "Keep", &second, HandleCallResultKind::Nothing);
    assert!(matches!(kept, Ok(HandleCallResult::Nothing)));
    collect(runtime);
    let HandleCallResult::Handle(kept) =
        call(runtime, "GetKept", &[], HandleCallResultKind::Handle).unwrap()
    else {
        panic!("expected a handle");
    };
    assert_eq!(text_of(runtime, &kept).as_deref(), Some("other-3"));
}

#[test]
fn floats_keep_their_places_among_handles() {
    let Some(runtime) = runtime() else {
        eprintln!("skipping: .NET is not installed");
        return;
    };
    let _collector = collector();
    let item = fresh(runtime, "Item");
    collect(runtime);
    let arguments = [
        HandleCallArgument::Float32(0.5),
        HandleCallArgument::Handle(&item),
        HandleCallArgument::Float32(100.25),
    ];
    let sum = call(
        runtime,
        "AddSingle",
        &arguments,
        HandleCallResultKind::Float32,
    );
    assert!(matches!(sum, Ok(HandleCallResult::Float32(value)) if value == 106.75));
}

#[test]
fn a_null_handle_passes_null_and_a_null_result_is_a_null_handle() {
    let Some(runtime) = runtime() else {
        eprintln!("skipping: .NET is not installed");
        return;
    };
    // SAFETY: 0 is the handle for `null`.
    let nothing = unsafe { ObjectHandle::from_raw(runtime, 0) };
    let is_null = call(
        runtime,
        "IsNull",
        &[HandleCallArgument::Handle(&nothing)],
        HandleCallResultKind::Integer,
    );
    assert!(matches!(is_null, Ok(HandleCallResult::Integer(value)) if value as i32 == 1));
    // `Pick(null, 4, null, 2.5)` returns its first argument.
    let picked = call(
        runtime,
        "Pick",
        &mixed(&nothing, &nothing),
        HandleCallResultKind::Handle,
    );
    assert!(matches!(picked, Ok(HandleCallResult::Handle(handle)) if handle.is_null()));
}

#[test]
fn an_exception_is_an_error_naming_its_type_and_message() {
    let Some(runtime) = runtime() else {
        eprintln!("skipping: .NET is not installed");
        return;
    };
    let _collector = collector();
    let (item, other) = (fresh(runtime, "Item"), fresh(runtime, "Other"));
    let failed = call(
        runtime,
        "Fail",
        &mixed(&item, &other),
        HandleCallResultKind::Integer,
    );
    match failed {
        Err(Error::Managed { type_name, message }) => {
            assert_eq!(type_name, "System.InvalidOperationException");
            assert_eq!(message, "no handles today");
        }
        other => panic!("expected the exception, got {other:?}"),
    }
    // The handles are still good after the throw.
    let measured = call(
        runtime,
        "Measure",
        &mixed(&item, &other),
        HandleCallResultKind::Integer,
    );
    assert!(matches!(measured, Ok(HandleCallResult::Integer(6049))));
}

#[test]
fn sixteen_arguments_are_passed_and_seventeen_are_refused() {
    let Some(runtime) = runtime() else {
        eprintln!("skipping: .NET is not installed");
        return;
    };
    let _collector = collector();
    assert_eq!(MAX_HANDLE_CALL_ARGUMENTS, 16);
    let item = fresh(runtime, "Item");
    collect(runtime);
    let mut expected = 0;
    let arguments: Vec<HandleCallArgument<'_>> = (0..MAX_HANDLE_CALL_ARGUMENTS)
        .map(|index| {
            let position = index as i64 + 1;
            match index % 4 {
                0 => {
                    expected += "item-7".len() as i64 * position;
                    HandleCallArgument::Handle(&item)
                }
                2 => {
                    expected += (index as i64 * 3) * position;
                    HandleCallArgument::Float64(index as f64 * 3.0)
                }
                _ => {
                    expected += (index as i64 + 100) * position;
                    HandleCallArgument::Integer(index as u64 + 100)
                }
            }
        })
        .collect();
    let weighed = call(runtime, "Weigh", &arguments, HandleCallResultKind::Integer);
    assert!(
        matches!(weighed, Ok(HandleCallResult::Integer(value)) if value as i64 == expected),
        "expected {expected}, got {weighed:?}"
    );

    let mut one_more = arguments.clone();
    one_more.push(HandleCallArgument::Integer(0));
    // The pointer is never called: the count is checked first.
    let refused =
        unsafe { runtime.call_with_handles(usize::MAX, &one_more, HandleCallResultKind::Integer) };
    assert!(matches!(
        refused,
        Err(Error::TooManyArguments { given: 17, max: 16 })
    ));
    let kinds: Vec<HandleCallArgumentKind> = one_more.iter().map(|a| a.kind()).collect();
    assert!(matches!(
        runtime.warm_handle_call(&kinds, HandleCallResultKind::Integer),
        Err(Error::TooManyArguments { given: 17, max: 16 })
    ));
}

/// What the detour's calls returned: a warmed shape's result, and a shape
/// nothing prepared.
type InDetour = (
    hao_runtime::Result<HandleCallResult>,
    hao_runtime::Result<HandleCallResult>,
);
static IN_DETOUR: Mutex<Option<InDetour>> = Mutex::new(None);

/// Runs in place of `Detoured`, jumped to from managed code: cooperative mode,
/// so `object_address` is still the object its caller passed.
extern "C" fn detour(object_address: usize, x: i32) -> i32 {
    // SAFETY: managed code jumps here with no transition.
    let _mode = unsafe { hao_runtime::gc_mode::CooperativeScope::enter() };
    let runtime = runtime().unwrap();
    // SAFETY: the thread has been in cooperative mode since it got the address.
    let seen = unsafe { ObjectHandle::from_object_address(runtime, object_address) }.unwrap();
    let joined = call(
        runtime,
        "Join",
        &mixed(&seen, &seen),
        HandleCallResultKind::String,
    );
    // Three floats and no result: a shape no test prepares. The pointer is
    // never called.
    let unprepared = unsafe {
        runtime.call_with_handles(
            usize::MAX,
            &[HandleCallArgument::Float32(1.0); 3],
            HandleCallResultKind::Nothing,
        )
    };
    *IN_DETOUR.lock().unwrap() = Some((joined, unprepared));
    x + 1
}

#[test]
fn a_raw_detour_calls_a_warmed_shape_and_is_refused_an_unwarmed_one() {
    let Some(runtime) = runtime() else {
        eprintln!("skipping: .NET is not installed");
        return;
    };
    let _collector = collector();
    runtime.warm_try_call().unwrap();
    let kinds = mixed_kinds();
    runtime
        .warm_handle_call(&kinds, HandleCallResultKind::String)
        .unwrap();
    // A second time changes nothing.
    runtime
        .warm_handle_call(&kinds, HandleCallResultKind::String)
        .unwrap();
    let call_detoured = entry(runtime, "CallDetoured");
    // Compiled before the detour runs: it cannot look a method up.
    entry(runtime, "Join");
    // SAFETY: `detour` has `Detoured`'s signature and stays alive.
    let _hook = unsafe {
        runtime.hook_method_raw(ASSEMBLY, TYPE, "Detoured", detour as *const () as *mut u8)
    }
    .unwrap();
    assert_eq!(
        unsafe { runtime.invoke(call_detoured, &[41]) }.unwrap() as i32,
        42
    );
    let (joined, unprepared) = IN_DETOUR.lock().unwrap().take().unwrap();
    match joined.unwrap() {
        HandleCallResult::String(text) => assert_eq!(text.as_deref(), Some("seen-9:seen-9")),
        other => panic!("expected a string, got {other:?}"),
    }
    match unprepared {
        Err(Error::Other(message)) => assert!(
            message.contains("warm_handle_call"),
            "unexpected message: {message}"
        ),
        other => panic!("expected a refusal, got {other:?}"),
    }
}

fn mixed_kinds() -> [HandleCallArgumentKind; 4] {
    [
        HandleCallArgumentKind::Handle,
        HandleCallArgumentKind::Integer,
        HandleCallArgumentKind::Handle,
        HandleCallArgumentKind::Float64,
    ]
}
