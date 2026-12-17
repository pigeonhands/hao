//! Round-trips hao-obf's reference-proxy protection -> hao-deob: redirect a direct
//! call through a generated forwarder, then deobfuscate and confirm the call site
//! targets the original method again.

use std::process::Command;

use hao::prelude::well_known::SystemType;
use hao::prelude::*;
use hao_obf::protections::reference_proxy::{ProxyMode, ReferenceProxy};
use hao_obf::Obfuscator;

/// `static int Target(int a) => a;` and `static int Caller(int x) => Target(x);`
/// (`x` is non-constant, so the proxied call can't just fold to a literal — the
/// forwarder must actually be inlined back to a direct call.)
fn module_with_call() -> Module {
    let mut module = Module::new("App", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let holder = module.add_static_class("App", "P").unwrap();
    let target = holder.add_method(
        Method::public_static(
            "Target",
            MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]),
        )
        .with_body(Emitter::build(|e| {
            e.ldarg(0);
            e.ret();
        })),
    );
    holder.add_method(
        Method::public_static(
            "Caller",
            MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]),
        )
        .with_body(Emitter::build(move |e| {
            e.ldarg(0);
            e.emit(Instruction::call(target.clone()));
            e.ret();
        })),
    );
    module
}

/// The simple name of the method `Caller`'s first call targets.
fn caller_call_target(module: &Module) -> Option<String> {
    let caller = module
        .all_methods()
        .into_iter()
        .find(|m| m.get().name == "Caller")?;
    let body = caller.get().body.clone()?;
    body.instructions
        .iter()
        .find(|i| i.is_call())
        .and_then(|i| i.callee())
        .map(|t| t.name())
}

#[test]
fn deobfuscates_reference_proxy() {
    let mut module = module_with_call();
    Obfuscator::new()
        .with_seed(1)
        .add_protection(ReferenceProxy::new())
        .obfuscate(&mut module)
        .unwrap();

    // Obfuscated: Caller now calls a generated forwarder, not Target directly.
    let obf_target = caller_call_target(&module).unwrap();
    assert!(
        obf_target.starts_with("proxy_"),
        "hao-obf should route through a forwarder, got {obf_target}"
    );

    // Deobfuscate: the call site targets Target again.
    let module = hao_deob::deobfuscate(module).unwrap();
    assert_eq!(
        caller_call_target(&module).as_deref(),
        Some("Target"),
        "the forwarder should be inlined back to the direct call"
    );
}

#[test]
fn deobfuscates_delegate_reference_proxy() {
    // `ProxyMode::Delegate` routes a static target through a generated delegate type:
    // the forwarder's body is `ldsfld d_N; ldarg…; callvirt Invoke; ret`, with no
    // direct token reference to the target. The deobfuscator must still fold the
    // whole chain (call site -> forwarder -> delegate -> target) back to a direct
    // `call Target`.
    let mut module = module_with_call();
    Obfuscator::new()
        .with_seed(1)
        .add_protection(ReferenceProxy {
            mode: ProxyMode::Delegate,
        })
        .obfuscate(&mut module)
        .unwrap();

    // Obfuscated: Caller routes through the forwarder, which hides the call
    // behind a delegate `Invoke` (no direct `Target` reference remains).
    let obf_target = caller_call_target(&module).unwrap();
    assert!(
        obf_target.starts_with("proxy_"),
        "hao-obf should route through a delegate forwarder, got {obf_target}"
    );

    let module = hao_deob::deobfuscate(module).unwrap();
    assert_eq!(
        caller_call_target(&module).as_deref(),
        Some("Target"),
        "the delegate forwarder should be inlined back to the direct call"
    );

    // The forwarder host and the generated delegate type are now dead and must be
    // swept up (HaoDelegate_N is named only by a HaoProxies field signature).
    let names: Vec<String> = module
        .all_types()
        .iter()
        .map(|t| t.get().name.clone())
        .collect();
    assert!(
        !names.iter().any(|n| n == "HaoProxies"),
        "dead proxy host should be removed, got {names:?}"
    );
    assert!(
        !names.iter().any(|n| n.starts_with("HaoDelegate_")),
        "dead delegate scaffolding should be removed, got {names:?}"
    );
    module.write().expect("deobfuscated image stays writable");
}

/// A console module whose `Main(string[] args)` mixes every proxyable call kind:
///
/// ```csharp
/// class C { int V; public C(int v) { V = v; } public int M(int x) => V + x; }
/// static int Target(int a) => a * 3;
/// static void Main(string[] args) {
///     var c = new C(Target(args.Length + 5));   // static call + newobj
///     Console.WriteLine(c.M(27));               // instance callvirt + external call
/// }
/// ```
///
/// With no arguments it prints `42`. `args.Length` keeps every value
/// non-constant, so the deobfuscator has to restore the calls, not fold them.
fn module_with_mixed_calls() -> Module {
    let mut module = Module::new("Px", ModuleKind::Console, TargetRuntime::NetCore(9));
    module.add_assembly_ref((
        WellKnownModule::SystemConsole,
        Version {
            major: 9,
            ..Default::default()
        },
    ));
    let object = module.corlib_type(SystemType::Object).unwrap();
    let object_ctor = module
        .import_method_on(
            &object,
            ".ctor",
            MethodSig::new_instance(TypeSig::VOID, vec![]),
        )
        .unwrap();
    let console = module
        .import_type_from("System.Console", SystemType::Console)
        .unwrap();
    let write_line = module
        .import_method_on(
            &console,
            "WriteLine",
            MethodSig::new_static(TypeSig::VOID, vec![TypeSig::INT32]),
        )
        .unwrap();

    let c = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::BeforeFieldInit,
        "App",
        "C",
        Some(object.clone()),
    ));
    let v = c.add_field(Field::new(
        FieldFlags::Private,
        "V",
        FieldSig { ty: TypeSig::INT32 },
    ));
    let v_load = v.clone();
    let ctor = c.add_method(
        Method::new_ctor(vec![TypeSig::INT32]).with_body(Emitter::build(move |e| {
            e.ldarg(0).call(object_ctor);
            e.ldarg(0).ldarg(1).stfld(v);
            e.ret();
        })),
    );
    let m = c.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::HideBySig,
            "M",
            MethodSig::new_instance(TypeSig::INT32, vec![TypeSig::INT32]),
        )
        .with_body(Emitter::build(move |e| {
            e.ldarg(0).ldfld(v_load).ldarg(1).op(OpCode::Add).ret();
        })),
    );

    let program = module.add_static_class("App", "Program").unwrap();
    let target = program.add_method(
        Method::public_static(
            "Target",
            MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]),
        )
        .with_body(Emitter::build(|e| {
            e.ldarg(0).ldc_i4(3).op(OpCode::Mul).ret();
        })),
    );
    let main = program.add_method(
        Method::public_static(
            "Main",
            MethodSig::new_static(TypeSig::VOID, vec![TypeSig::sz_array(TypeSig::STRING)]),
        )
        .with_body(Emitter::build(move |e| {
            e.ldarg(0).op(OpCode::Ldlen).op(OpCode::Conv_I4);
            e.ldc_i4(5).op(OpCode::Add);
            e.call(target).newobj(ctor);
            e.ldc_i4(27).callvirt(m);
            e.call(write_line).ret();
        })),
    );
    module.entry_point = Some(main);
    module
}

/// `(opcode, callee name)` for every call/newobj in `Main`, in order.
fn main_calls(module: &Module) -> Vec<(OpCode, String)> {
    let main = module
        .all_methods()
        .into_iter()
        .find(|m| m.get().name == "Main")
        .expect("Main");
    let body = main.get().body.clone().expect("Main body");
    body.instructions
        .iter()
        .filter(|i| matches!(i.opcode, OpCode::Call | OpCode::Callvirt | OpCode::Newobj))
        .filter_map(|i| Some((i.opcode, i.callee()?.name())))
        .collect()
}

fn obfuscate_proxies(module: &mut Module, mode: ProxyMode) {
    Obfuscator::new()
        .with_seed(1)
        .add_protection(ReferenceProxy { mode })
        .obfuscate(module)
        .unwrap();
}

/// Static calls, instance calls and `newobj`s all come back to their original
/// opcode and target, and the proxy scaffolding is swept, in both modes.
#[test]
fn deobfuscates_mixed_call_kinds() {
    for mode in [ProxyMode::Forwarder, ProxyMode::Delegate] {
        let mut module = module_with_mixed_calls();
        let original = main_calls(&module);
        obfuscate_proxies(&mut module, mode);

        let proxied = main_calls(&module);
        assert!(
            proxied
                .iter()
                .all(|(op, name)| *op == OpCode::Call && name.starts_with("proxy_")),
            "{mode:?}: every site should go through a forwarder, got {proxied:?}"
        );

        let module = hao_deob::deobfuscate(module).unwrap();
        assert_eq!(
            main_calls(&module),
            original,
            "{mode:?}: every forwarder should be inlined back to its original call"
        );
        let names: Vec<String> = module
            .all_types()
            .iter()
            .map(|t| t.get().name.clone())
            .collect();
        assert!(
            !names
                .iter()
                .any(|n| n == "HaoProxies" || n.starts_with("HaoDelegate_")),
            "{mode:?}: dead proxy scaffolding should be removed, got {names:?}"
        );
        module.write().expect("deobfuscated image stays writable");
    }
}

/// Runs `module` under `dotnet` and returns its stdout, or `None` when dotnet
/// is not installed.
fn run_with_dotnet(module: &Module, tag: &str) -> Option<String> {
    let data = module.write().expect("write");
    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("reference_proxy_run")
        .join(tag);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("Px.dll"), &data).unwrap();
    std::fs::write(
        dir.join("Px.runtimeconfig.json"),
        r#"{"runtimeOptions":{"tfm":"net9.0","framework":{"name":"Microsoft.NETCore.App","version":"9.0.0"}}}"#,
    )
    .unwrap();
    let output = Command::new("dotnet")
        .arg(dir.join("Px.dll"))
        .output()
        .ok()?;
    assert!(
        output.status.success(),
        "{tag}: exe failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Some(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// The original, the obfuscated and the deobfuscated programs all print the
/// same thing.
#[test]
fn deobfuscated_mixed_proxies_still_run() {
    let Some(expected) = run_with_dotnet(&module_with_mixed_calls(), "original") else {
        eprintln!("skipping run: dotnet not installed");
        return;
    };
    assert_eq!(expected, "42\n");
    for mode in [ProxyMode::Forwarder, ProxyMode::Delegate] {
        let mut module = module_with_mixed_calls();
        obfuscate_proxies(&mut module, mode);
        let obf = run_with_dotnet(&module, &format!("{mode:?}-obf")).unwrap();
        assert_eq!(obf, expected, "{mode:?}: obfuscated output differs");

        let module = hao_deob::deobfuscate(module).unwrap();
        let deob = run_with_dotnet(&module, &format!("{mode:?}-deob")).unwrap();
        assert_eq!(deob, expected, "{mode:?}: deobfuscated output differs");
    }
}
