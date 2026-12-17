//! Method bodies skipped at load time (`skip_method_bodies`) can be read back
//! afterwards from the module's retained image, and reloaded bodies resolve
//! their tokens against the module's own entries.

use hao::prelude::well_known::SystemType;
use hao::prelude::*;

/// Per-method IL instruction counts, in type/method order.
fn body_instruction_counts(module: &Module) -> Vec<usize> {
    let mut counts = Vec::new();
    for ty in module.all_types() {
        for method in &ty.get().methods {
            counts.push(
                method
                    .get()
                    .body
                    .as_ref()
                    .map(|b| b.instructions.len())
                    .unwrap_or(0),
            );
        }
    }
    counts
}

/// A module whose `Caller` method calls its `Callee` method, so a reloaded
/// `Caller` body carries a Method token that must resolve back to the module's
/// own `Callee` entry.
fn module_with_call() -> (Vec<u8>, Module) {
    let mut module = Module::new("Reload", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let object = module.corlib_type(SystemType::Object).unwrap();
    let ty = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "NS",
        "C",
        Some(object),
    ));
    let callee = ty.add_method(
        Method::public_static("Callee", MethodSig::new_static(TypeSig::VOID, vec![])).with_body(
            Emitter::build(|e| {
                e.ldstr("hi");
                e.pop();
                e.ret();
            }),
        ),
    );
    ty.add_method(
        Method::public_static("Caller", MethodSig::new_static(TypeSig::VOID, vec![])).with_body(
            Emitter::build(|e| {
                e.call(callee.clone());
                e.ret();
            }),
        ),
    );
    let bytes = module.write().expect("write module");
    (bytes, module)
}

#[test]
fn skipped_bodies_are_loadable_afterwards() {
    let (bytes, _) = module_with_call();

    // A normal load decodes every body.
    let full = Module::from_bytes(&bytes).unwrap();
    let full_counts = body_instruction_counts(&full);
    assert!(full_counts.iter().any(|&c| c > 0), "base load has bodies");

    // skip_method_bodies leaves them all unread.
    let opts = ModuleLoadOptions::default().with_skip_method_bodies(true);
    let lazy = Module::from_bytes_with_options(&bytes, opts).unwrap();
    assert!(
        body_instruction_counts(&lazy).iter().all(|&c| c == 0),
        "skip_method_bodies leaves every body None"
    );

    // Loading them afterwards recovers exactly the normal-load bodies.
    let loaded = lazy.load_all_bodies().unwrap();
    assert_eq!(loaded, 2, "two IL bodies filled");
    assert_eq!(body_instruction_counts(&lazy), full_counts);

    // Idempotent: nothing left to fill.
    assert_eq!(lazy.load_all_bodies().unwrap(), 0);
}

#[test]
fn reloaded_token_resolves_to_the_modules_own_entry() {
    let (bytes, _) = module_with_call();
    let opts = ModuleLoadOptions::default().with_skip_method_bodies(true);
    let module = Module::from_bytes_with_options(&bytes, opts).unwrap();

    let ty = module
        .all_types()
        .into_iter()
        .find(|t| t.get().name == "C")
        .unwrap();
    let method = |name: &str| {
        ty.get()
            .methods
            .iter()
            .find(|m| m.get().name == name)
            .cloned()
            .unwrap()
    };
    let callee = method("Callee");
    let caller = method("Caller");

    assert!(module.load_body(&caller).unwrap(), "Caller body loaded");

    // The `call` operand in the reloaded body is the module's own Callee entry.
    let caller_body = caller.get();
    let body = caller_body.body.as_ref().unwrap();
    let called = body.instructions.iter().find_map(|i| match &i.operand {
        Operand::Token(MemberToken::Method(m)) => Some(m.clone()),
        _ => None,
    });
    let called = called.expect("reloaded body has a Method call token");
    assert!(
        called.ptr_eq(&callee),
        "the reloaded call token points at the module's own Callee entry"
    );
}

#[test]
fn reload_is_a_noop_without_an_image() {
    // A freshly built (never-loaded) module has no image to re-read.
    let (_, module) = module_with_call();
    // `module` here was built in memory, not loaded from bytes, so it carries no
    // image: reload reports nothing to do rather than erroring.
    assert_eq!(module.load_all_bodies().unwrap(), 0);
}
