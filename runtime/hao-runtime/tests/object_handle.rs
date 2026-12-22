#![cfg(all(feature = "coreclr", target_arch = "x86_64"))]

//! Object and string results that stay valid on a thread outside managed
//! code: [`Runtime::call_returning_handle`], [`Runtime::call_returning_string`]
//! and the [`Runtime::call_on_handle`] family, while another thread forces
//! collections, and from a raw detour's cooperative mode.

use std::sync::{
    atomic::{AtomicBool, AtomicI64, Ordering},
    Arc, OnceLock,
};

use hao::{
    dotnet::{
        entries::{
            well_known::{ExceptionMethod, GcMethod, StringMethod, SystemType},
            Method,
        },
        il::{Emitter, OpCode},
        md::streams::tables_stream::MethodImplFlags,
        module::{ModuleKind, TargetRuntime},
        signature::{MethodSig, TypeSig},
    },
    Module,
};
use hao_runtime::{Error, Runtime};

const ASSEMBLY: &str = "RootedResults";
const TYPE: &str = "RootedResults.Ops";

/// ```csharp
/// public static class RootedResults.Ops {
///     public static object Box(int n) => n;
///     public static int Unbox(object boxed, int add) => (int)boxed + add;
///     public static object Rebox(object boxed, int add) => (int)boxed + add;
///     public static object Same(object o) => o;
///     public static string TextOf(object o) => o == null ? null : o.ToString();
///     public static int IsNull(object o) => o == null ? 1 : 0;
///     public static object Nothing() => null;
///     public static string Text() => string.Concat("item", "-7");
///     public static string NoText() => null;
///     public static object Fail() => throw new Exception("boom");
///     public static void Collect(int count) { while (count-- > 0) GC.Collect(); }
///     [NoInlining] public static int Detoured(int x) => x + 1;   // long enough to patch
/// }
/// ```
fn assembly() -> Vec<u8> {
    let mut module = Module::new(
        ASSEMBLY,
        ModuleKind::Dll,
        TargetRuntime::NetCoreImplementation(9),
    );
    let int32 = module.corlib_type(SystemType::Int32).unwrap();
    let concat = module
        .import_well_known_method(StringMethod::Concat2)
        .unwrap();
    let collect = module.import_well_known_method(GcMethod::Collect).unwrap();
    let new_exception = module
        .import_well_known_method(ExceptionMethod::NewMessage)
        .unwrap();
    let to_string = module
        .import_corlib_method(
            SystemType::Object,
            "ToString",
            MethodSig::new_instance(TypeSig::STRING, vec![]),
        )
        .unwrap();
    let ty = module.add_static_class(ASSEMBLY, "Ops").unwrap();
    let add = |name: &str, returns: TypeSig, params: Vec<TypeSig>, body: &dyn Fn(&mut Emitter)| {
        ty.add_method(
            Method::public_static(name, MethodSig::new_static(returns, params))
                .with_body(Emitter::build(|e| body(e))),
        )
    };
    add("Box", TypeSig::OBJECT, vec![TypeSig::INT32], &|e| {
        e.ldarg(0).box_(int32.clone()).ret();
    });
    add(
        "Unbox",
        TypeSig::INT32,
        vec![TypeSig::OBJECT, TypeSig::INT32],
        &|e| {
            e.ldarg(0)
                .unbox_any(int32.clone())
                .ldarg(1)
                .op(OpCode::Add)
                .ret();
        },
    );
    add(
        "Rebox",
        TypeSig::OBJECT,
        vec![TypeSig::OBJECT, TypeSig::INT32],
        &|e| {
            e.ldarg(0)
                .unbox_any(int32.clone())
                .ldarg(1)
                .op(OpCode::Add)
                .box_(int32.clone())
                .ret();
        },
    );
    add("Same", TypeSig::OBJECT, vec![TypeSig::OBJECT], &|e| {
        e.ldarg(0).ret();
    });
    add("TextOf", TypeSig::STRING, vec![TypeSig::OBJECT], &|e| {
        e.ldarg(0).if_else(
            |e| {
                e.ldarg(0).callvirt(to_string.clone());
            },
            |e| {
                e.ldnull();
            },
        );
        e.ret();
    });
    add("IsNull", TypeSig::INT32, vec![TypeSig::OBJECT], &|e| {
        e.ldarg(0).ldnull().op(OpCode::Ceq).ret();
    });
    add("Nothing", TypeSig::OBJECT, vec![], &|e| {
        e.ldnull().ret();
    });
    add("Text", TypeSig::STRING, vec![], &|e| {
        e.ldstr("item").ldstr("-7").call(concat.clone()).ret();
    });
    add("NoText", TypeSig::STRING, vec![], &|e| {
        e.ldnull().ret();
    });
    add("Fail", TypeSig::OBJECT, vec![], &|e| {
        e.ldstr("boom")
            .newobj(new_exception.clone())
            .op(OpCode::Throw);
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
    let detoured = add("Detoured", TypeSig::INT32, vec![TypeSig::INT32], &|e| {
        // x == (x / 7) * 7 + x % 7
        e.ldarg(0)
            .ldc_i4(7)
            .op(OpCode::Div)
            .ldc_i4(7)
            .op(OpCode::Mul);
        e.ldarg(0).ldc_i4(7).op(OpCode::Rem).op(OpCode::Add);
        e.ldc_i4(1).op(OpCode::Add).ret();
    });
    detoured.get_mut().impl_flags |= MethodImplFlags::NoInlining;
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

#[test]
fn a_string_result_is_copied_out() {
    let Some(runtime) = runtime() else {
        eprintln!("skipping: .NET is not installed");
        return;
    };
    let text = unsafe { runtime.call_returning_string(entry(runtime, "Text"), &[]) }.unwrap();
    assert_eq!(text.as_deref(), Some("item-7"));
    let none = unsafe { runtime.call_returning_string(entry(runtime, "NoText"), &[]) }.unwrap();
    assert_eq!(none, None);
}

#[test]
fn a_handle_names_its_object_across_collections() {
    let Some(runtime) = runtime() else {
        eprintln!("skipping: .NET is not installed");
        return;
    };
    let (make, unbox, collect) = (
        entry(runtime, "Box"),
        entry(runtime, "Unbox"),
        entry(runtime, "Collect"),
    );
    let (rebox, text_of) = (entry(runtime, "Rebox"), entry(runtime, "TextOf"));
    let stop = Arc::new(AtomicBool::new(false));
    let collector = {
        let stop = stop.clone();
        std::thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                unsafe { runtime.invoke(collect, &[2]) }.unwrap();
            }
        })
    };
    let kept = unsafe { runtime.call_returning_handle(make, &[41]) }.unwrap();
    assert!(!kept.is_null());
    for round in 0..2_000u64 {
        // A short-lived handle per round, so handles are freed under load too.
        let fresh = unsafe { runtime.call_returning_handle(make, &[round]) }.unwrap();
        let sum = unsafe { runtime.call_on_handle(unbox, &fresh, &[1]) }.unwrap();
        assert_eq!(sum as u32 as u64, round + 1);
        let sum = unsafe { runtime.call_on_handle(unbox, &kept, &[1]) }.unwrap();
        assert_eq!(sum as i32, 42);
        // An object made from the handle's object comes back rooted too.
        let next = unsafe { runtime.call_on_handle_returning_handle(rebox, &fresh, &[2]) }.unwrap();
        let sum = unsafe { runtime.call_on_handle(unbox, &next, &[0]) }.unwrap();
        assert_eq!(sum as u32 as u64, round + 2);
        let text = unsafe { runtime.call_on_handle_returning_string(text_of, &next, &[]) };
        assert_eq!(text.unwrap(), Some((round + 2).to_string()));
    }
    stop.store(true, Ordering::Relaxed);
    collector.join().unwrap();
}

#[test]
fn a_null_result_is_a_null_handle() {
    let Some(runtime) = runtime() else {
        eprintln!("skipping: .NET is not installed");
        return;
    };
    let nothing = unsafe { runtime.call_returning_handle(entry(runtime, "Nothing"), &[]) }.unwrap();
    assert!(nothing.is_null());
    assert_eq!(nothing.as_raw(), 0);
    let is_null = unsafe { runtime.call_on_handle(entry(runtime, "IsNull"), &nothing, &[]) };
    assert_eq!(is_null.unwrap() as i32, 1);
    // A null receiver is passed as null, and a null result is a null handle
    // or no string.
    let same = entry(runtime, "Same");
    let still_nothing =
        unsafe { runtime.call_on_handle_returning_handle(same, &nothing, &[]) }.unwrap();
    assert!(still_nothing.is_null());
    let text_of = entry(runtime, "TextOf");
    let no_text = unsafe { runtime.call_on_handle_returning_string(text_of, &nothing, &[]) };
    assert_eq!(no_text.unwrap(), None);
}

#[test]
fn an_exception_is_an_error_and_too_many_arguments_are_refused() {
    let Some(runtime) = runtime() else {
        eprintln!("skipping: .NET is not installed");
        return;
    };
    match unsafe { runtime.call_returning_handle(entry(runtime, "Fail"), &[]) } {
        Err(Error::Managed { type_name, message }) => {
            assert_eq!(type_name, "System.Exception");
            assert_eq!(message, "boom");
        }
        other => panic!("expected a managed exception, got {other:?}"),
    }
    let boxed = unsafe { runtime.call_returning_handle(entry(runtime, "Box"), &[1]) }.unwrap();
    assert!(matches!(
        unsafe { runtime.call_on_handle(entry(runtime, "Unbox"), &boxed, &[0; 6]) },
        Err(Error::TooManyArguments { given: 6, max: 5 })
    ));
    let rebox = entry(runtime, "Rebox");
    assert!(matches!(
        unsafe { runtime.call_on_handle_returning_handle(rebox, &boxed, &[0; 6]) },
        Err(Error::TooManyArguments { given: 6, max: 5 })
    ));
    let text_of = entry(runtime, "TextOf");
    assert!(matches!(
        unsafe { runtime.call_on_handle_returning_string(text_of, &boxed, &[0; 6]) },
        Err(Error::TooManyArguments { given: 6, max: 5 })
    ));
    // An exception thrown with a handle as the receiver is an error too:
    // unboxing a string as an int.
    let text = unsafe { runtime.call_returning_handle(entry(runtime, "Text"), &[]) }.unwrap();
    match unsafe { runtime.call_on_handle_returning_handle(rebox, &text, &[1]) } {
        Err(Error::Managed { type_name, .. }) => {
            assert_eq!(type_name, "System.InvalidCastException");
        }
        other => panic!("expected a managed exception, got {other:?}"),
    }
}

static SUM_INSIDE_DETOUR: AtomicI64 = AtomicI64::new(-1);
static TEXT_INSIDE_DETOUR: OnceLock<Option<String>> = OnceLock::new();
static REBOXED_TEXT_INSIDE_DETOUR: OnceLock<Option<String>> = OnceLock::new();
static ENTRIES: OnceLock<[usize; 5]> = OnceLock::new();

/// Runs in place of `Detoured`, jumped to from managed code: cooperative mode.
extern "C" fn detour(x: i32) -> i32 {
    // SAFETY: managed code jumps here with no transition.
    let _mode = unsafe { hao_runtime::gc_mode::CooperativeScope::enter() };
    let runtime = runtime().unwrap();
    let [make, unbox, text, rebox, text_of] = *ENTRIES.get().unwrap();
    let boxed = unsafe { runtime.call_returning_handle(make, &[x as u64]) }.unwrap();
    let sum = unsafe { runtime.call_on_handle(unbox, &boxed, &[1]) }.unwrap();
    SUM_INSIDE_DETOUR.store(sum as i32 as i64, Ordering::SeqCst);
    let _ = TEXT_INSIDE_DETOUR.set(unsafe { runtime.call_returning_string(text, &[]) }.unwrap());
    let reboxed = unsafe { runtime.call_on_handle_returning_handle(rebox, &boxed, &[2]) }.unwrap();
    let reboxed_text = unsafe { runtime.call_on_handle_returning_string(text_of, &reboxed, &[]) };
    let _ = REBOXED_TEXT_INSIDE_DETOUR.set(reboxed_text.unwrap());
    x + 1
}

#[test]
fn the_calls_work_from_a_cooperative_thread_once_warmed() {
    let Some(runtime) = runtime() else {
        eprintln!("skipping: .NET is not installed");
        return;
    };
    ENTRIES
        .set([
            entry(runtime, "Box"),
            entry(runtime, "Unbox"),
            entry(runtime, "Text"),
            entry(runtime, "Rebox"),
            entry(runtime, "TextOf"),
        ])
        .unwrap();
    runtime.warm_try_call().unwrap();
    let detoured = entry(runtime, "Detoured");
    // SAFETY: `detour` has `Detoured`'s signature and stays alive.
    let _hook = unsafe {
        runtime.hook_method_raw(ASSEMBLY, TYPE, "Detoured", detour as *const () as *mut u8)
    }
    .unwrap();
    assert_eq!(
        unsafe { runtime.invoke(detoured, &[41]) }.unwrap() as i32,
        42
    );
    assert_eq!(SUM_INSIDE_DETOUR.load(Ordering::SeqCst), 42);
    assert_eq!(TEXT_INSIDE_DETOUR.get().unwrap().as_deref(), Some("item-7"));
    assert_eq!(
        REBOXED_TEXT_INSIDE_DETOUR.get().unwrap().as_deref(),
        Some("43")
    );
}
