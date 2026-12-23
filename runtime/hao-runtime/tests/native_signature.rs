#![cfg(feature = "coreclr")]
#![cfg(target_arch = "x86_64")]

//! `Runtime::native_signature` on CoreCLR: what the runtime says of a method
//! by its code is what hao reads from its metadata, and it says it where
//! metadata doesn't. Passes without running anything where .NET is not
//! installed.

mod common;

use std::sync::OnceLock;

use common::declared_structs::{
    add_method, assert_same_signature, by_value, declare_struct, declared_structs, CLASS,
};
use hao::{
    dotnet::{
        entries::{well_known::SystemType, Method, TypeDef},
        il::{Emitter, MemberToken},
        md::streams::tables_stream::{MethodFlags, TypeAttributes},
        module::{ModuleKind, TargetRuntime},
        signature::{MethodSig, SignatureFlags, TypeSig},
    },
    Module,
};
use hao_runtime::Runtime;
use native::{DataModel, Struct, Type};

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

#[test]
fn a_method_is_described_as_its_metadata_says() {
    let Some(runtime) = runtime() else { return };
    let declared = declared_structs("Declared", DOTNET_9, true);
    runtime.load_module(&declared.module).unwrap();
    for method in &declared.methods {
        let method = method.get();
        let entry = runtime
            .method_pointer("Declared", &format!("Declared.{CLASS}"), &method.name)
            .unwrap() as usize;
        let described = runtime
            .native_signature(entry)
            .unwrap_or_else(|error| panic!("{}: {error}", method.name));
        let from_metadata = method.native_signature().unwrap();
        assert_same_signature(&method.name, &described, &from_metadata);
    }
}

/// ```csharp
/// [StructLayout(LayoutKind.Auto)] public struct Auto { byte a; long b; short c; }
/// [StructLayout(LayoutKind.Sequential, Size = 12)] public struct Wide { int a; }
/// public class Player {
///     public Player(int health) { }
///     // Calls the constructor and returns its entry point.
///     public static nint Construct();
///     public void Heal(int amount) { }
///     public int Heal(float amount) => 0;
///     public static void Overloaded(int? id, int x) { }
///     public static void Overloaded(string name, int x) { }
///     public static ref short Slot(int index);
///     public static void TakeAuto(Auto a) { }
///     public static void TakeWide(Wide w) { }
///     public static void TakeSpan(ReadOnlySpan<char> text) { }
/// }
/// ```
fn odd_methods() -> Module {
    let mut module = Module::new("Odd", ModuleKind::Dll, DOTNET_9);
    let auto = declare_struct(
        &mut module,
        "Auto",
        TypeAttributes::AutoLayout,
        (0, 0),
        &[
            (TypeSig::BYTE, None),
            (TypeSig::INT64, None),
            (TypeSig::INT16, None),
        ],
    );
    let wide = declare_struct(
        &mut module,
        "Wide",
        TypeAttributes::SequentialLayout,
        (0, 12),
        &[(TypeSig::INT32, None)],
    );
    let nullable = module.corlib_type(SystemType::Nullable_1).unwrap();
    let nullable_int = TypeSig::GenericInst {
        generic: Box::new(TypeSig::ValueType(nullable)),
        args: vec![TypeSig::INT32],
    };
    let object = module.corlib_type(SystemType::Object).unwrap();
    let span = module.corlib_type(SystemType::ReadOnlySpan_1).unwrap();
    let span_of_char = TypeSig::GenericInst {
        generic: Box::new(TypeSig::ValueType(span)),
        args: vec![TypeSig::CHAR],
    };
    let player = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "Odd",
        "Player",
        Some(object),
    ));
    let instance = |name: &str, flags: MethodFlags, returns: TypeSig, param: TypeSig| {
        let has_result = returns != TypeSig::VOID;
        let mut signature = MethodSig::new_static(returns, vec![param]);
        signature.flags |= SignatureFlags::HAS_THIS;
        player.add_method(
            Method::new(MethodFlags::Public | flags, name, signature).with_body(Emitter::build(
                |e| {
                    if has_result {
                        e.ldc_i4(0);
                    }
                    e.ret();
                },
            )),
        )
    };
    let special = MethodFlags::SpecialName | MethodFlags::RTSpecialName;
    let constructor = instance(".ctor", special, TypeSig::VOID, TypeSig::INT32);
    instance("Heal", MethodFlags::empty(), TypeSig::VOID, TypeSig::INT32);
    instance(
        "Heal",
        MethodFlags::empty(),
        TypeSig::INT32,
        TypeSig::FLOAT32,
    );
    let constructor = MemberToken::Method(constructor);
    player.add_method(
        Method::public_static(
            "Construct",
            MethodSig::new_static(TypeSig::NATIVE_INT, vec![]),
        )
        .with_body(Emitter::build(|e| {
            e.ldc_i4(5).newobj(constructor.clone()).pop();
            e.ldftn(constructor.clone()).ret();
        })),
    );
    let add = |name: &str, returns: TypeSig, params: Vec<TypeSig>| {
        add_method(&player, name, returns, params)
    };
    add(
        "Overloaded",
        TypeSig::VOID,
        vec![nullable_int, TypeSig::INT32],
    );
    add(
        "Overloaded",
        TypeSig::VOID,
        vec![TypeSig::STRING, TypeSig::INT32],
    );
    let short_ref = TypeSig::ByRef(Box::new(TypeSig::INT16));
    add("Slot", short_ref, vec![TypeSig::INT32]);
    add("TakeAuto", TypeSig::VOID, vec![by_value(&auto)]);
    add("TakeWide", TypeSig::VOID, vec![by_value(&wide)]);
    add("TakeSpan", TypeSig::VOID, vec![span_of_char]);
    module
}

fn odd(runtime: &Runtime) {
    static LOADED: OnceLock<()> = OnceLock::new();
    LOADED.get_or_init(|| runtime.load_module(&odd_methods()).unwrap());
}

fn player_method(runtime: &Runtime, name: &str) -> usize {
    odd(runtime);
    runtime.method_pointer("Odd", "Odd.Player", name).unwrap() as usize
}

#[test]
fn each_overload_has_its_own_signature() {
    let Some(runtime) = runtime() else { return };
    odd(runtime);
    let signature = |entry: hao_runtime::Result<*const std::ffi::c_void>| {
        runtime.native_signature(entry.unwrap() as usize).unwrap()
    };
    let overload = |name, parameters: &[&str]| {
        signature(runtime.find_method_from_loaded_sig("Odd", "Odd.Player", name, parameters))
    };
    let by_name = overload("Overloaded", &["string", "int"]);
    assert_eq!(by_name.args(), [Type::Pointer, Type::I32]);
    // Found by the number of parameters alone, which both have.
    let by_id = signature(runtime.find_method_from_loaded("Odd", "Odd.Player", "Overloaded", 2));
    let nullable = Struct::builder().fields([Type::U8, Type::I32]).build();
    assert_eq!(by_id.args(), [nullable.into(), Type::I32]);

    let healed = overload("Heal", &["float"]);
    assert_eq!(healed.args(), [Type::Pointer, Type::F32]);
    assert_eq!(healed.ret(), &Type::I32);
    assert!(healed.this_before_hidden_return());
    let healed = overload("Heal", &["int"]);
    assert_eq!(healed.args(), [Type::Pointer, Type::I32]);
    assert_eq!(healed.ret(), &Type::Void);
}

#[test]
fn an_auto_layout_struct_has_the_offsets_the_runtime_chose() {
    let Some(runtime) = runtime() else { return };
    let signature = runtime
        .native_signature(player_method(runtime, "TakeAuto"))
        .unwrap();
    let [Type::Struct(auto)] = signature.args() else {
        panic!("{signature:?}");
    };
    let layout = auto.layout(DataModel::host());
    let offset = |field: &str| {
        // From the start of a boxed one, which has a header before the fields.
        runtime.field_offset("Odd", "Odd.Auto", field).unwrap() - size_of::<usize>()
    };
    assert_eq!(layout.offsets, ["f0", "f1", "f2"].map(offset));
    assert_eq!(layout.size, 16);
}

#[test]
fn a_ref_struct_is_described_and_a_size_no_field_has_is_refused() {
    let Some(runtime) = runtime() else { return };
    let span = runtime
        .native_signature(player_method(runtime, "TakeSpan"))
        .unwrap();
    let expected = Struct::builder().fields([Type::Pointer, Type::I32]).build();
    assert_eq!(span.args(), [Type::from(expected)]);

    let why = runtime
        .native_signature(player_method(runtime, "TakeWide"))
        .unwrap_err()
        .to_string();
    assert!(why.contains("`Odd.Wide` has no native type"), "{why}");
    assert!(why.contains("12 bytes"), "{why}");
}

#[test]
fn what_a_returned_ref_points_to_is_described() {
    let Some(runtime) = runtime() else { return };
    let slot = player_method(runtime, "Slot");
    assert_eq!(
        runtime.native_signature(slot).unwrap().ret(),
        &Type::Pointer
    );
    assert_eq!(runtime.returned_ref_type(slot).unwrap(), Some(Type::I16));
    let auto = player_method(runtime, "TakeAuto");
    assert_eq!(runtime.returned_ref_type(auto).unwrap(), None);
}

#[test]
fn a_constructor_takes_this_and_returns_nothing() {
    let Some(runtime) = runtime() else { return };
    let construct = player_method(runtime, "Construct");
    // SAFETY: a static method taking nothing.
    let constructor = unsafe { runtime.invoke(construct, &[]) }.unwrap() as usize;
    let signature = runtime.native_signature(constructor).unwrap();
    assert_eq!(signature.args(), [Type::Pointer, Type::I32]);
    assert_eq!(signature.ret(), &Type::Void);
}

#[test]
fn an_address_inside_the_code_will_do_and_one_in_no_method_is_an_error() {
    let Some(runtime) = runtime() else { return };
    let entry = player_method(runtime, "Slot");
    // SAFETY: a method's entry point.
    let code = unsafe { hao_runtime::jit::resolve_jit_body(entry) }.unwrap();
    assert_eq!(
        runtime.native_signature(code + 1).unwrap(),
        runtime.native_signature(entry).unwrap()
    );
    let outside = runtime.native_signature(runtime as *const Runtime as usize);
    assert!(
        matches!(outside, Err(hao_runtime::Error::NotFound(_))),
        "{outside:?}"
    );
}

#[test]
fn a_thread_inside_managed_code_can_ask() {
    let Some(runtime) = runtime() else { return };
    let slot = player_method(runtime, "Slot");
    runtime.warm_try_call().unwrap();
    // SAFETY: nothing here runs managed code by a direct call.
    let _inside = unsafe { hao_runtime::gc_mode::CooperativeScope::enter() };
    let signature = runtime.native_signature(slot);
    drop(_inside);
    assert_eq!(signature.unwrap().args(), [Type::I32]);
}
