#![cfg(all(feature = "coreclr", target_arch = "x86_64"))]

//! What a `hook_method` callback can receive and return, and what is refused:
//! the hook's detour is built from the method's own signature, and the closure's
//! is checked against it.

use std::{
    cell::RefCell,
    ffi::c_void,
    sync::{
        atomic::{AtomicI32, AtomicUsize, Ordering},
        Arc, OnceLock,
    },
};

use hao::{
    dotnet::{
        entries::{
            well_known::{
                InvalidOperationExceptionMethod, StringMethod, SystemRuntimeCompilerServicesType,
                SystemRuntimeInteropServicesType, SystemType,
            },
            CustomAttribute, Field, GenericParam, Method, TypeDef, TypeDefOrRef,
        },
        il::{Emitter, MethodBody, OpCode},
        md::streams::tables_stream::{FieldFlags, MethodFlags, MethodImplFlags, TypeAttributes},
        module::{ModuleKind, TargetRuntime},
        signature::{FieldSig, MethodSig, TypeSig},
    },
    Module,
};
use hao_runtime::{ClrObject, Error, MethodHook, Original, Runtime};

const ASSEMBLY: &str = "HookSignatures";
const TYPE: &str = "HookSignatures.Targets";

/// ```csharp
/// public ref struct Args { public void* Values; public int Count; }
/// public abstract class Shape { public abstract void Draw(); }
/// public static class Holder<T> { public static void Clear() { } }
///
/// public static class Targets {
///     public static double Mix(int a, double b, float c, long d, byte e) => a + b + c + d + e;
///     public static bool IsPositive(int x) => x > 0;
///     public static bool Call(in long name, Args args, out long ret) { ret = name + args.Count; return true; }
///     public static int Length(string s) => s.Length;
///     public static int Checked(int x) => x >= 0 ? x : throw new InvalidOperationException("negative");
///     public static int Factorial(int n) => n < 2 ? 1 : n * Factorial(n - 1);
///     public static void Take(Args args) { }
///
///     // 1000 + Checked(x), or -1 when it throws InvalidOperationException.
///     [UnmanagedCallersOnly] public static int DriveChecked(int x);
///     [UnmanagedCallersOnly] public static double DriveMix();
///     [UnmanagedCallersOnly] public static long DriveCall(long name, int count);
///     [UnmanagedCallersOnly] public static int DriveLength();   // Length("four")
/// }
/// ```
fn fixture() -> Vec<u8> {
    let mut module = Module::new(
        ASSEMBLY,
        ModuleKind::Dll,
        TargetRuntime::NetCoreImplementation(9),
    );
    let uco = module
        .corlib_attribute(SystemRuntimeInteropServicesType::UnmanagedCallersOnlyAttribute)
        .unwrap();
    let args = args_struct(&mut module);
    abstract_type(&mut module);
    generic_type(&mut module);

    let invalid_operation = module
        .corlib_type(SystemType::InvalidOperationException)
        .unwrap();
    let new_invalid_operation = module
        .import_well_known_method(InvalidOperationExceptionMethod::NewMessage)
        .unwrap();
    let string_length = module
        .import_well_known_method(StringMethod::GetLength)
        .unwrap();

    let ty = module.add_static_class(ASSEMBLY, "Targets").unwrap();
    let target = |name: &str, ret: TypeSig, params: Vec<TypeSig>, body: MethodBody| {
        let mut method =
            Method::public_static(name, MethodSig::new_static(ret, params)).with_body(body);
        method.impl_flags |= MethodImplFlags::NoInlining;
        ty.add_method(method)
    };
    let mix = target(
        "Mix",
        TypeSig::FLOAT64,
        vec![
            TypeSig::INT32,
            TypeSig::FLOAT64,
            TypeSig::FLOAT32,
            TypeSig::INT64,
            TypeSig::BYTE,
        ],
        Emitter::build(|e| {
            e.ldarg(0).op(OpCode::Conv_R8);
            for index in 1..5 {
                e.ldarg(index).op(OpCode::Conv_R8).op(OpCode::Add);
            }
            e.ret();
        }),
    );
    target(
        "IsPositive",
        TypeSig::BOOL,
        vec![TypeSig::INT32],
        Emitter::build(|e| {
            e.ldarg(0).ldc_i4(0).op(OpCode::Cgt).ret();
        }),
    );
    let by_ref = || TypeSig::ByRef(Box::new(TypeSig::INT64));
    let count_field = args.1.clone();
    let call = target(
        "Call",
        TypeSig::BOOL,
        vec![by_ref(), args.0.clone(), by_ref()],
        Emitter::build(|e| {
            e.ldarg(2).ldarg(0).op(OpCode::Ldind_I8);
            e.ldarga(1).ldfld(count_field.clone()).op(OpCode::Conv_I8);
            e.op(OpCode::Add).op(OpCode::Stind_I8);
            e.ldc_i4(1).ret();
        }),
    );
    let length = target(
        "Length",
        TypeSig::INT32,
        vec![TypeSig::STRING],
        Emitter::build(|e| {
            e.ldarg(0).callvirt(string_length.clone()).ret();
        }),
    );
    let checked = target(
        "Checked",
        TypeSig::INT32,
        vec![TypeSig::INT32],
        Emitter::build(|e| {
            let ok = e.label();
            e.ldarg(0).ldc_i4(0).branch(OpCode::Bge, ok);
            e.ldstr("negative").newobj(new_invalid_operation.clone());
            e.op(OpCode::Throw);
            e.mark(ok);
            e.ldarg(0).ret();
        }),
    );
    let factorial = target(
        "Factorial",
        TypeSig::INT32,
        vec![TypeSig::INT32],
        Emitter::build(|e| {
            e.ldc_i4(0).ret();
        }),
    );
    factorial.get_mut().body = Some(Emitter::build(|e| {
        let more = e.label();
        e.ldarg(0).ldc_i4(2).branch(OpCode::Bge, more);
        e.ldc_i4(1).ret();
        e.mark(more);
        e.ldarg(0).ldarg(0).ldc_i4(1).op(OpCode::Sub);
        e.call(factorial.clone()).op(OpCode::Mul).ret();
    }));
    target(
        "Take",
        TypeSig::VOID,
        vec![args.0.clone()],
        Emitter::build(|e| {
            e.ret();
        }),
    );

    let driver = |name: &str, ret: TypeSig, params: Vec<TypeSig>, body: MethodBody| {
        ty.add_method(
            Method::public_static(name, MethodSig::new_static(ret, params))
                .with_attribute(uco.clone())
                .with_body(body),
        );
    };
    driver(
        "DriveChecked",
        TypeSig::INT32,
        vec![TypeSig::INT32],
        Emitter::build(|e| {
            let result = e.declare_local(TypeSig::INT32);
            e.try_catch(
                invalid_operation,
                |e| {
                    e.ldarg(0).call(checked);
                    e.ldc_i4(1000).op(OpCode::Add).stloc(result);
                },
                |e| {
                    e.op(OpCode::Pop).ldc_i4(-1).stloc(result);
                },
            );
            e.ldloc(result).ret();
        }),
    );
    driver(
        "DriveMix",
        TypeSig::FLOAT64,
        vec![],
        Emitter::build(|e| {
            e.ldc_i4(1);
            // 0.5 and 0.25f
            e.ldc_i4(1)
                .op(OpCode::Conv_R8)
                .ldc_i4(2)
                .op(OpCode::Conv_R8)
                .op(OpCode::Div);
            e.ldc_i4(1)
                .op(OpCode::Conv_R4)
                .ldc_i4(4)
                .op(OpCode::Conv_R4)
                .op(OpCode::Div);
            e.ldc_i8(1 << 40);
            e.ldc_i4(200).call(mix).ret();
        }),
    );
    driver(
        "DriveCall",
        TypeSig::INT64,
        vec![TypeSig::INT64, TypeSig::INT32],
        Emitter::build(|e| {
            let packed = e.declare_local(args.0.clone());
            let ret = e.declare_local(TypeSig::INT64);
            e.ldloca(packed).ldarg(1).stfld(args.1.clone());
            e.ldarga(0).ldloc(packed).ldloca(ret).call(call);
            let ok = e.label();
            e.branch(OpCode::Brtrue, ok);
            e.ldc_i8(-1).ret();
            e.mark(ok);
            e.ldloc(ret).ret();
        }),
    );
    driver(
        "DriveLength",
        TypeSig::INT32,
        vec![],
        Emitter::build(|e| {
            e.ldstr("four").call(length).ret();
        }),
    );
    module.write().unwrap()
}

/// `Args`' signature and its `Count` field.
fn args_struct(module: &mut Module) -> (TypeSig, hao::prelude::Entry<Field>) {
    let value_type = module.corlib_type(SystemType::ValueType).unwrap();
    let ty = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Sealed | TypeAttributes::SequentialLayout,
        ASSEMBLY,
        "Args",
        Some(value_type),
    ));
    let ref_struct = module
        .corlib_attribute(SystemRuntimeCompilerServicesType::IsByRefLikeAttribute)
        .unwrap();
    ty.get_mut()
        .custom_attributes
        .push(CustomAttribute::without_arguments(ref_struct));
    let pointer = TypeSig::Ptr(Box::new(TypeSig::VOID));
    ty.add_field(Field::new(
        FieldFlags::Public,
        "Values",
        FieldSig::new(pointer),
    ));
    let count = ty.add_field(Field::new(
        FieldFlags::Public,
        "Count",
        FieldSig::new(TypeSig::INT32),
    ));
    (TypeSig::ValueType(TypeDefOrRef::TypeDef(ty)), count)
}

fn abstract_type(module: &mut Module) {
    let object = module.corlib_type(SystemType::Object).unwrap();
    let ty = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Abstract,
        ASSEMBLY,
        "Shape",
        Some(object),
    ));
    let mut draw = Method::public_static("Draw", MethodSig::new_instance(TypeSig::VOID, vec![]));
    draw.flags.remove(MethodFlags::Static);
    draw.flags |= MethodFlags::Virtual | MethodFlags::Abstract | MethodFlags::NewSlot;
    ty.add_method(draw);
}

fn generic_type(module: &mut Module) {
    let ty = module.add_static_class(ASSEMBLY, "Holder`1").unwrap();
    ty.add_generic_param(GenericParam::new(0, "T"));
    ty.add_method(
        Method::public_static("Clear", MethodSig::new_static(TypeSig::VOID, vec![])).with_body(
            Emitter::build(|e| {
                e.ret();
            }),
        ),
    );
}

/// The runtime with the fixture loaded, or `None` without .NET.
fn runtime() -> Option<&'static Runtime> {
    static RUNTIME: OnceLock<Option<Runtime>> = OnceLock::new();
    let runtime = RUNTIME.get_or_init(|| {
        hao_runtime::find_dotnet_root()?;
        let runtime = Runtime::coreclr().unwrap();
        runtime.load_assembly_bytes(ASSEMBLY, &fixture()).unwrap();
        Some(runtime)
    });
    if runtime.is_none() {
        eprintln!("skipping: .NET is not installed");
    }
    runtime.as_ref()
}

fn driver<F: Copy>(runtime: &Runtime, name: &str) -> F {
    let pointer = runtime.function_pointer(ASSEMBLY, TYPE, name).unwrap();
    assert_eq!(size_of::<F>(), size_of::<usize>());
    unsafe { std::mem::transmute_copy(&pointer) }
}

fn error_of(result: hao_runtime::Result<MethodHook>) -> String {
    match result {
        Ok(_) => panic!("the hook was installed"),
        Err(error) => error.to_string(),
    }
}

#[test]
fn mixed_integers_and_floats_arrive_in_order() {
    let Some(runtime) = runtime() else { return };
    let drive: extern "C" fn() -> f64 = driver(runtime, "DriveMix");
    let sum = 1.0 + 0.5 + 0.25 + (1u64 << 40) as f64 + 200.0;
    assert_eq!(drive(), sum, "sanity: the original");
    let hook = runtime
        .hook_method(
            ASSEMBLY,
            TYPE,
            "Mix",
            |a: i32, b: f64, c: f32, d: i64, e: u8, original: Original<_, f64>| {
                assert_eq!((a, b, c, d, e), (1, 0.5, 0.25, 1 << 40, 200));
                original.call((a + 1, b, c, d, e)) * 2.0
            },
        )
        .unwrap();
    assert_eq!(drive(), (sum + 1.0) * 2.0);
    hook.remove().unwrap();
    assert_eq!(drive(), sum);
}

#[test]
fn a_bool_is_returned_as_one() {
    let Some(runtime) = runtime() else { return };
    let entry = runtime
        .method_pointer(ASSEMBLY, TYPE, "IsPositive")
        .unwrap() as usize;
    let _hook = runtime
        .hook_method(
            ASSEMBLY,
            TYPE,
            "IsPositive",
            |x: i32, original: Original<_, bool>| !original.call((x,)),
        )
        .unwrap();
    let is_positive = |x: i32| unsafe { runtime.invoke(entry, &[x as u32 as u64]) }.unwrap() & 0xFF;
    assert_eq!((is_positive(5), is_positive(-5)), (0, 1));
}

/// By reference in and out, and a struct argument, which the callback sees as a
/// pointer to a copy.
#[test]
fn references_and_a_struct_are_passed_as_pointers() {
    #[repr(C)]
    struct Args {
        values: *const c_void,
        count: i32,
    }
    let Some(runtime) = runtime() else { return };
    let drive: extern "C" fn(i64, i32) -> i64 = driver(runtime, "DriveCall");
    assert_eq!(drive(40, 2), 42, "sanity: the original");
    let _hook = runtime
        .hook_method(
            ASSEMBLY,
            TYPE,
            "Call",
            |name: *mut c_void,
             args: *mut c_void,
             ret: *mut c_void,
             original: Original<_, bool>| {
                let args_struct = unsafe { &mut *args.cast::<Args>() };
                assert_eq!(unsafe { *name.cast::<i64>() }, 40);
                assert_eq!((args_struct.values.is_null(), args_struct.count), (true, 2));
                args_struct.count = 5;
                let result = original.call((name, args, ret));
                unsafe { *ret.cast::<i64>() += 1000 };
                result
            },
        )
        .unwrap();
    assert_eq!(drive(40, 2), 1045);
}

#[test]
fn an_object_argument_can_be_read() {
    let Some(runtime) = runtime() else { return };
    let drive: extern "C" fn() -> i32 = driver(runtime, "DriveLength");
    let _hook = runtime
        .hook_method(
            ASSEMBLY,
            TYPE,
            "Length",
            |s: ClrObject, original: Original<_, i32>| {
                let text = self::runtime().unwrap().read_managed_string(s).unwrap();
                assert_eq!(text.as_deref(), Some("four"));
                original.call((s,)) + 10
            },
        )
        .unwrap();
    assert_eq!(drive(), 14);
}

#[test]
fn an_exception_from_the_original_reaches_the_managed_caller() {
    let Some(runtime) = runtime() else { return };
    let drive: extern "C" fn(i32) -> i32 = driver(runtime, "DriveChecked");
    assert_eq!((drive(1), drive(-1)), (1001, -1), "sanity: the original");

    let finished = Arc::new(AtomicI32::new(0));
    let counter = finished.clone();
    let hook = runtime
        .hook_method(
            ASSEMBLY,
            TYPE,
            "Checked",
            move |x: i32, original: Original<_, i32>| {
                let result = original.call((x,));
                if x == -7 {
                    // Calling again drops the exception.
                    return original.call((7,));
                }
                counter.fetch_add(1, Ordering::SeqCst);
                result + 10
            },
        )
        .unwrap();
    assert_eq!(drive(1), 1011);
    assert_eq!(drive(-1), -1, "caught by the driver, not by the callback");
    assert_eq!(finished.load(Ordering::SeqCst), 2, "the callback went on");
    assert_eq!(drive(-7), 1007);
    assert_eq!(drive(2), 1012, "the runtime is none the worse");
    hook.remove().unwrap();
    assert_eq!((drive(1), drive(-1)), (1001, -1));
}

/// The original of a recursive method calls the hook again.
#[test]
fn callbacks_nest() {
    let Some(runtime) = runtime() else { return };
    static DEPTH: AtomicUsize = AtomicUsize::new(0);
    static DEEPEST: AtomicUsize = AtomicUsize::new(0);
    let entry = runtime.method_pointer(ASSEMBLY, TYPE, "Factorial").unwrap() as usize;
    let _hook = runtime
        .hook_method(
            ASSEMBLY,
            TYPE,
            "Factorial",
            |n: i32, original: Original<_, i32>| {
                let depth = DEPTH.fetch_add(1, Ordering::SeqCst) + 1;
                DEEPEST.fetch_max(depth, Ordering::SeqCst);
                let result = original.call((n,));
                DEPTH.fetch_sub(1, Ordering::SeqCst);
                result
            },
        )
        .unwrap();
    assert_eq!(unsafe { runtime.invoke(entry, &[6]) }.unwrap() as i32, 720);
    assert_eq!(DEEPEST.load(Ordering::SeqCst), 6);
}

#[test]
fn an_original_kept_past_its_callback_panics_when_used() {
    thread_local! {
        static KEPT: RefCell<Option<Original<(ClrArgs,), ()>>> = const { RefCell::new(None) };
    }
    type ClrArgs = *mut c_void;
    let Some(runtime) = runtime() else { return };
    let entry = runtime.method_pointer(ASSEMBLY, TYPE, "Take").unwrap() as usize;
    let _hook = runtime
        .hook_method(
            ASSEMBLY,
            TYPE,
            "Take",
            |_args: ClrArgs, original: Original<(ClrArgs,), ()>| {
                KEPT.set(Some(original));
            },
        )
        .unwrap();
    unsafe { runtime.invoke(entry, &[0, 0]) }.unwrap();
    let kept = KEPT.take().expect("the hook ran");
    let used = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        kept.call((std::ptr::null_mut(),));
    }));
    assert!(used.is_err());
}

#[test]
fn a_closure_that_does_not_match_the_method_is_refused() {
    let Some(runtime) = runtime() else { return };
    let error = error_of(runtime.hook_method(
        ASSEMBLY,
        TYPE,
        "Length",
        |_: i32, original: Original<(i32,), i32>| original.call((0,)),
    ));
    assert!(error.contains("argument 0 is an object"), "{error}");
    let error = error_of(runtime.hook_method(
        ASSEMBLY,
        TYPE,
        "Length",
        |s: ClrObject, original: Original<_, f64>| original.call((s,)),
    ));
    assert!(error.contains("returns a 4-byte integer"), "{error}");
    let error = error_of(runtime.hook_method(
        ASSEMBLY,
        TYPE,
        "Length",
        |original: Original<(), i32>| original.call(()),
    ));
    assert!(error.contains("takes 1 arguments"), "{error}");
}

#[test]
fn a_method_that_can_not_be_hooked_is_an_error() {
    let Some(runtime) = runtime() else { return };
    let error = error_of(runtime.hook_method(
        ASSEMBLY,
        "HookSignatures.Shape",
        "Draw",
        |this: ClrObject, original: Original<_, ()>| original.call((this,)),
    ));
    assert!(error.contains("HookSignatures.Shape::Draw"), "{error}");
    let error = error_of(runtime.hook_method(
        ASSEMBLY,
        "HookSignatures.Holder`1[[System.Int32]]",
        "Clear",
        |original: Original<_, ()>| original.call(()),
    ));
    assert!(error.contains("generic type"), "{error}");
    let missing = runtime.hook_method(ASSEMBLY, TYPE, "Missing", |original: Original<_, ()>| {
        original.call(())
    });
    assert!(matches!(missing, Err(Error::NotFound(_))));
}
