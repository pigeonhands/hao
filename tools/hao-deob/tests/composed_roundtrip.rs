//! Round-trips COMPOSED obfuscations through hao-deob, best-effort.
//!
//! opaque-field-predicates seeds its guard from a runtime BCL call, so under the
//! independence principle hao-deob cannot resolve the guard and is not expected
//! to. These tests therefore assert what still holds under composition: the
//! *other* protection's reversal where it is independently recoverable (a pooled
//! constant), and that hao-deob stays sound in the presence of a guard it cannot
//! remove (it never corrupts the module).

use hao::dotnet::il::{Const, OpCode};
use hao::prelude::*;
use hao_obf::protections::constant_pool::ConstantPool;
use hao_obf::protections::opaque_field::OpaqueFieldPredicates;
use hao_obf::protections::reference_proxy::ReferenceProxy;
use hao_obf::Obfuscator;

const VALUE: i32 = 9999;

/// `static int Get() => 9999;`
fn module_with_constant() -> Module {
    let mut module = Module::new("Pool", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let holder = module.add_static_class("Pool", "Holder").unwrap();
    holder.add_method(
        Method::public_static("Get", MethodSig::new_static(TypeSig::INT32, vec![])).with_body(
            Emitter::build(|e| {
                e.ldc_i4(VALUE);
                e.ret();
            }),
        ),
    );
    module
}

fn get_body(module: &Module) -> hao::dotnet::il::MethodBody {
    module
        .all_methods()
        .into_iter()
        .find(|m| m.get().name == "Get")
        .expect("Get exists")
        .get()
        .body
        .clone()
        .expect("Get has a body")
}

#[test]
fn deobfuscates_opaque_field_plus_constant_pool() {
    let mut module = module_with_constant();
    // Pipeline order runs opaque-field before constant-pool, so the guard's
    // value is pooled — reproducing the cross-`.cctor` dependency.
    Obfuscator::new()
        .with_seed(1)
        .add_protection(OpaqueFieldPredicates::new())
        .add_protection(ConstantPool::new())
        .obfuscate(&mut module)
        .unwrap();

    // Obfuscated: `Get` now reads a static (the opaque-field guard and/or the
    // pooled literal) — it was a plain `ldc; ret` before.
    let obf = get_body(&module);
    assert!(
        obf.instructions.iter().any(|i| i.opcode == OpCode::Ldsfld),
        "obfuscated Get should load a static (guard/pool)"
    );

    // Deobfuscated (best-effort): the pooled literal is independently
    // recoverable, so the constant comes back. The opaque-field guard is seeded
    // from a runtime call, so its `ldsfld` may remain — hao-deob is not expected
    // to resolve it, only to stay sound.
    let module = hao_deob::deobfuscate(module).unwrap();
    let deob = get_body(&module);
    assert!(
        deob.instructions
            .iter()
            .any(|i| i.const_value() == Some(Const::I4(VALUE))),
        "the pooled constant should be recovered: {:?}",
        deob.instructions
            .iter()
            .map(|i| i.opcode)
            .collect::<Vec<_>>(),
    );
}

/// `static int Target(int a) => a;` and `static int Caller(int x) => Target(x);`.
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

/// reference-proxy wraps `Caller`'s call to `Target` in a forwarder, then
/// opaque-field-predicates (later in the pipeline) prepends a runtime-seeded
/// guard to that forwarder — which hides its thin-forwarder shape from the
/// inliner. Composing the two is strictly stronger than either alone, so under
/// the independence principle hao-deob is not expected to inline the proxy here;
/// this asserts the obf composed correctly and that hao-deob stays sound.
#[test]
fn reference_proxy_under_opaque_field_is_sound_through_deob() {
    let mut module = module_with_call();
    Obfuscator::new()
        .with_seed(1)
        .add_protection(ReferenceProxy::new())
        .add_protection(OpaqueFieldPredicates::new())
        .obfuscate(&mut module)
        .unwrap();

    // Obfuscated: the call is redirected through a forwarder, not `Target`.
    assert_ne!(
        caller_call_target(&module).as_deref(),
        Some("Target"),
        "the call should be proxied"
    );

    // Deobfuscated (best-effort): the runtime-seeded guard on the forwarder
    // defeats the inliner, so the proxy may remain. hao-deob must not corrupt the
    // module — it still writes a valid image.
    let module = hao_deob::deobfuscate(module).unwrap();
    assert!(
        module.write().is_ok(),
        "the deobfuscated module should still write"
    );
}

/// anti-debug and anti-tamper inject runtime guards into `<Module>::.cctor`
/// (a `Debugger.IsAttached` exit and a `HaoAntiTamper.Verify` check) plus a
/// `HaoAntiTamper` type. hao-deob must strip the guards and drop the dead
/// scaffolding + marker, leaving a module that still writes.
#[test]
fn strips_injected_cctor_checks_and_scaffolding() {
    use hao_obf::protections::anti_debug::AntiDebug;
    use hao_obf::protections::anti_tamper::AntiTamper;

    let mut module = module_with_constant();
    Obfuscator::new()
        .with_seed(1)
        .add_protection(AntiDebug::new())
        .add_protection(AntiTamper::new())
        .obfuscate(&mut module)
        .unwrap();

    // Obfuscated: anti-tamper injected the `HaoAntiTamper` type.
    assert!(
        module
            .all_types()
            .iter()
            .any(|t| t.get().name == "HaoAntiTamper"),
        "anti-tamper should inject HaoAntiTamper"
    );

    let module = hao_deob::deobfuscate(module).unwrap();

    // Deobfuscated: no injected scaffolding or marker types remain.
    let leftover: Vec<String> = module
        .all_types()
        .iter()
        .map(|t| t.get().name.clone())
        .filter(|n| n.starts_with("Hao") || n.contains("ObfuscatedByHao"))
        .collect();
    assert!(
        leftover.is_empty(),
        "injected types should be removed: {leftover:?}"
    );

    // No injected guard calls survive anywhere.
    for m in module.all_methods() {
        if let Some(body) = m.get().body.clone() {
            for insn in &body.instructions {
                if let Some(callee) = insn.callee() {
                    let name = callee.name();
                    assert_ne!(
                        name, "Verify",
                        "HaoIntegrity::Verify call should be stripped"
                    );
                    assert_ne!(
                        name, "get_IsAttached",
                        "the anti-debug check should be stripped"
                    );
                }
            }
        }
    }

    // The cleaned module still writes a valid image.
    assert!(module.write().is_ok(), "the cleaned module should write");
}
