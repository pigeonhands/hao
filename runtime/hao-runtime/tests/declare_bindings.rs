#![cfg(feature = "coreclr")]

//! `bindings!` declares statics that resolve and call, in each of its forms.

use hao_runtime::Runtime;

#[derive(hao::TypeRegistry, Clone, Copy)]
#[registry(namespace = "System", assembly = "System.Private.CoreLib")]
enum CoreType {
    Environment,
    Math,
}

#[derive(hao::MethodRegistry, Clone, Copy)]
#[registry(on = CoreType::Math)]
enum MathMethod {
    #[sig(static "Min" (i32, i32) -> i32)]
    MinInt32,
    #[sig(static "Sign" (i32) -> i32)]
    SignInt32,
}

hao_runtime::bindings! {
    /// The number of processors, as the runtime counts them.
    PROCESSOR_COUNT: CoreType::Environment, "get_ProcessorCount" 0;
    // `Abs` has one overload per numeric type, all with one parameter.
    ABS: CoreType::Math, "Abs" 1 ("System.Int32");
    MAX: CoreType::Math, "Max" ("int", "int");
    #[allow(dead_code)]
    SIGN: MathMethod::SignInt32;
    MIN: MathMethod::MinInt32;
}

#[test]
fn every_form_names_what_it_binds() {
    assert_eq!(PROCESSOR_COUNT.assembly(), "System.Private.CoreLib");
    assert_eq!(PROCESSOR_COUNT.type_name(), "System.Environment");
    assert_eq!(PROCESSOR_COUNT.method_name(), "get_ProcessorCount");
    assert_eq!(PROCESSOR_COUNT.param_count(), 0);

    assert_eq!((ABS.method_name(), ABS.param_count()), ("Abs", 1));
    assert_eq!(ABS.first_param(), Some("System.Int32"));

    assert_eq!((MAX.method_name(), MAX.param_count()), ("Max", 2));
    assert_eq!(MAX.params(), Some(&["int", "int"][..]));

    assert_eq!(MIN.type_name(), "System.Math");
    assert_eq!((MIN.method_name(), MIN.param_count()), ("Min", 2));
}

#[test]
fn declared_bindings_resolve_and_call() {
    if hao_runtime::find_dotnet_root().is_none() {
        eprintln!("skipping: .NET is not installed");
        return;
    }
    let runtime = Runtime::coreclr().unwrap();
    assert!(PROCESSOR_COUNT.call0(&runtime).unwrap() as i32 >= 1);
    assert_eq!(
        ABS.call1(&runtime, -42i32 as u32 as u64).unwrap() as i32,
        42
    );
    assert_eq!(MAX.call2(&runtime, 40, 42).unwrap() as i32, 42);
}
