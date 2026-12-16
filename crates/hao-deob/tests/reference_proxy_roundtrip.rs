//! Round-trips hao-obf's reference-proxy protection -> hao-deob: redirect a direct
//! call through a generated forwarder, then deobfuscate and confirm the call site
//! targets the original method again.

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
