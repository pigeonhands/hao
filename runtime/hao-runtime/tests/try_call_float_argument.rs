#![cfg(all(feature = "coreclr", target_arch = "x86_64"))]

//! [`Runtime::try_call_void_f32`] and [`Runtime::try_call_void_f64`]: the
//! integers and the float reach the method whatever the integer count, an
//! exception comes back as an error, and both hold from a raw detour's
//! cooperative mode once the helpers are warmed.

use std::sync::{Mutex, OnceLock};

use hao::{
    dotnet::{
        entries::{well_known::SystemType, Field, Method},
        il::{Emitter, OpCode},
        md::streams::tables_stream::MethodImplFlags,
        module::{ModuleKind, TargetRuntime},
        signature::{FieldSig, MethodSig, TypeSig},
    },
    Module,
};
use hao_runtime::{Error, Runtime};

const ASSEMBLY: &str = "FloatArguments";
const TYPE: &str = "FloatArguments.Ops";

/// The most integer arguments before the float.
const MAX_INTEGERS: usize = 6;

/// ```csharp
/// public static class FloatArguments.Ops {
///     public static long Integers;
///     public static double Value;
///
///     // One per integer count n from 0 to 6, for `float` and for `double`:
///     public static void Single2(long a, long b, float value) {
///         Integers = (0 * 10 + a) * 10 + b;
///         Value = value;
///     }
///     public static void Double2(long a, long b, double value) { /* the same */ }
///
///     public static void Fail(long a, float value)
///         => throw new InvalidOperationException("no float today");
///     public static void FailDouble(long a, double value)
///         => throw new InvalidOperationException("no double today");
///     public static long LastIntegers() => Integers;
///     public static double LastValue() => Value;
///     [NoInlining] public static int Detoured(int x) => x + 1;   // long enough to patch
/// }
/// ```
fn assembly() -> Vec<u8> {
    let mut module = Module::new(
        ASSEMBLY,
        ModuleKind::Dll,
        TargetRuntime::NetCoreImplementation(9),
    );
    let new_invalid_operation = module
        .import_corlib_method(
            SystemType::InvalidOperationException,
            ".ctor",
            MethodSig::new_instance(TypeSig::VOID, vec![TypeSig::STRING]),
        )
        .unwrap();
    let ty = module.add_static_class(ASSEMBLY, "Ops").unwrap();
    let integers = ty.add_field(Field::public_static(
        "Integers",
        FieldSig::new(TypeSig::INT64),
    ));
    let value = ty.add_field(Field::public_static(
        "Value",
        FieldSig::new(TypeSig::FLOAT64),
    ));
    let add = |name: &str, returns: TypeSig, params: Vec<TypeSig>, body: &dyn Fn(&mut Emitter)| {
        ty.add_method(
            Method::public_static(name, MethodSig::new_static(returns, params))
                .with_body(Emitter::build(|e| body(e))),
        )
    };
    for (prefix, float) in [("Single", TypeSig::FLOAT32), ("Double", TypeSig::FLOAT64)] {
        for integer_count in 0..=MAX_INTEGERS {
            let mut params = vec![TypeSig::INT64; integer_count];
            params.push(float.clone());
            add(
                &format!("{prefix}{integer_count}"),
                TypeSig::VOID,
                params,
                &|e| {
                    e.ldc_i4(0).op(OpCode::Conv_I8);
                    for argument in 0..integer_count as u16 {
                        e.ldc_i4(10).op(OpCode::Conv_I8).op(OpCode::Mul);
                        e.ldarg(argument).op(OpCode::Add);
                    }
                    e.stsfld(integers.clone());
                    e.ldarg(integer_count as u16).op(OpCode::Conv_R8);
                    e.stsfld(value.clone()).ret();
                },
            );
        }
    }
    for (name, float, message) in [
        ("Fail", TypeSig::FLOAT32, "no float today"),
        ("FailDouble", TypeSig::FLOAT64, "no double today"),
    ] {
        add(name, TypeSig::VOID, vec![TypeSig::INT64, float], &|e| {
            e.ldstr(message)
                .newobj(new_invalid_operation.clone())
                .op(OpCode::Throw);
        });
    }
    add("LastIntegers", TypeSig::INT64, vec![], &|e| {
        e.ldsfld(integers.clone()).ret();
    });
    add("LastValue", TypeSig::FLOAT64, vec![], &|e| {
        e.ldsfld(value.clone()).ret();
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

/// The methods store into two static fields, so the tests that read them back
/// take turns.
static FIELDS: Mutex<()> = Mutex::new(());

/// The integer arguments `1, 2, …, count` and the number the methods make of
/// them (their decimal digits).
fn integers(count: usize) -> (Vec<u64>, u64) {
    let arguments: Vec<u64> = (1..=count as u64).collect();
    let digits = arguments
        .iter()
        .fold(0, |digits, digit| digits * 10 + digit);
    (arguments, digits)
}

/// What the last `Single<n>`/`Double<n>` call stored.
fn stored(runtime: &Runtime) -> (u64, f64) {
    let last_integers = entry(runtime, "LastIntegers");
    let last_value = entry(runtime, "LastValue");
    unsafe {
        (
            runtime.try_call_integers(last_integers, &[]).unwrap(),
            runtime.try_call_f64(last_value, &[]).unwrap(),
        )
    }
}

#[test]
fn the_integers_and_the_float_arrive_for_every_integer_count() {
    let Some(runtime) = runtime() else {
        eprintln!("skipping: .NET is not installed");
        return;
    };
    let _fields = FIELDS.lock().unwrap_or_else(|e| e.into_inner());
    for count in 0..=MAX_INTEGERS {
        let (arguments, digits) = integers(count);
        // Not exactly representable, so a `float` passed as a `double` (or the
        // reverse) would not read back equal.
        let single = 0.1f32 + count as f32;
        let method = entry(runtime, &format!("Single{count}"));
        unsafe { runtime.try_call_void_f32(method, &arguments, single) }.unwrap();
        assert_eq!(stored(runtime), (digits, single as f64), "float, {count}");

        let double = -0.1f64 - count as f64;
        let method = entry(runtime, &format!("Double{count}"));
        unsafe { runtime.try_call_void_f64(method, &arguments, double) }.unwrap();
        assert_eq!(stored(runtime), (digits, double), "double, {count}");
    }
}

fn assert_invalid_operation(result: hao_runtime::Result<()>, expected_message: &str) {
    match result {
        Err(Error::Managed { type_name, message }) => {
            assert_eq!(type_name, "System.InvalidOperationException");
            assert_eq!(message, expected_message);
        }
        other => panic!("expected a managed exception, got {other:?}"),
    }
}

#[test]
fn an_exception_is_an_error_and_too_many_integers_are_refused() {
    let Some(runtime) = runtime() else {
        eprintln!("skipping: .NET is not installed");
        return;
    };
    let fail = entry(runtime, "Fail");
    assert_invalid_operation(
        unsafe { runtime.try_call_void_f32(fail, &[1], 1.5) },
        "no float today",
    );
    let fail_double = entry(runtime, "FailDouble");
    assert_invalid_operation(
        unsafe { runtime.try_call_void_f64(fail_double, &[1], 1.5) },
        "no double today",
    );
    // Refused before anything is called.
    assert!(matches!(
        unsafe { runtime.try_call_void_f32(fail, &[0; 7], 1.5) },
        Err(Error::TooManyArguments { given: 7, max: 6 })
    ));
    assert!(matches!(
        unsafe { runtime.try_call_void_f64(fail_double, &[0; 7], 1.5) },
        Err(Error::TooManyArguments { given: 7, max: 6 })
    ));
}

/// The entry points the detour calls, resolved before it runs: `Single2`,
/// `Double6`, `Fail`, `FailDouble`, `LastIntegers`, `LastValue`.
static ENTRIES: OnceLock<[usize; 6]> = OnceLock::new();
/// What the detour saw: what each of the two stores left in the fields, and
/// the two failures.
#[allow(clippy::type_complexity)]
static INSIDE_DETOUR: OnceLock<((u64, f64), (u64, f64), [hao_runtime::Result<()>; 2])> =
    OnceLock::new();

/// Runs in place of `Detoured`, jumped to from managed code: cooperative mode.
extern "C" fn detour(x: i32) -> i32 {
    // SAFETY: managed code jumps here with no transition.
    let _mode = unsafe { hao_runtime::gc_mode::CooperativeScope::enter() };
    let runtime = runtime().unwrap();
    let [single2, double6, fail, fail_double, last_integers, last_value] = *ENTRIES.get().unwrap();
    let stored = || unsafe {
        (
            runtime.try_call_integers(last_integers, &[]).unwrap(),
            runtime.try_call_f64(last_value, &[]).unwrap(),
        )
    };
    unsafe { runtime.try_call_void_f32(single2, &[4, 2], 0.1) }.unwrap();
    let after_single = stored();
    unsafe { runtime.try_call_void_f64(double6, &[6, 5, 4, 3, 2, 1], 0.1) }.unwrap();
    let after_double = stored();
    let failures = unsafe {
        [
            runtime.try_call_void_f32(fail, &[1], 1.5),
            runtime.try_call_void_f64(fail_double, &[1], 1.5),
        ]
    };
    let _ = INSIDE_DETOUR.set((after_single, after_double, failures));
    x + 1
}

#[test]
fn the_calls_work_from_a_cooperative_thread_once_warmed() {
    let Some(runtime) = runtime() else {
        eprintln!("skipping: .NET is not installed");
        return;
    };
    let _fields = FIELDS.lock().unwrap_or_else(|e| e.into_inner());
    ENTRIES
        .set([
            entry(runtime, "Single2"),
            entry(runtime, "Double6"),
            entry(runtime, "Fail"),
            entry(runtime, "FailDouble"),
            entry(runtime, "LastIntegers"),
            entry(runtime, "LastValue"),
        ])
        .unwrap();
    runtime.warm_try_call().unwrap();
    // The warmed helpers leave the route of a thread outside managed code as
    // it was.
    unsafe { runtime.try_call_void_f32(entry(runtime, "Single1"), &[9], 2.5) }.unwrap();
    assert_eq!(stored(runtime), (9, 2.5));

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
    let (after_single, after_double, failures) =
        INSIDE_DETOUR.get().expect("the detour did not run");
    assert_eq!(*after_single, (42, 0.1f32 as f64));
    assert_eq!(*after_double, (654_321, 0.1));
    let [single_failure, double_failure] = failures;
    for (failure, expected_message) in [
        (single_failure, "no float today"),
        (double_failure, "no double today"),
    ] {
        match failure {
            Err(Error::Managed { type_name, message }) => {
                assert_eq!(type_name, "System.InvalidOperationException");
                assert_eq!(message, expected_message);
            }
            other => panic!("expected a managed exception, got {other:?}"),
        }
    }
}
