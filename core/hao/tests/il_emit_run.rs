//! `il_emit!` semantics proven by execution: each test builds a console module
//! with a trivial `Run` method, patches it by splicing an `il_emit!` fragment in
//! with [`MethodBody::insert_with`], then runs it under `dotnet` (skipped when
//! the runtime is absent) and checks the process exit code.

use hao::dotnet::il::MemberToken;
use hao::prelude::*;
use hao::testing::run_under_dotnet;

/// Run `main` as the entry point, returning its exit code (`None` without
/// `dotnet`).
fn run(mut module: Module, main: &MemberToken, name: &str) -> Option<i32> {
    let MemberToken::Method(main) = main else {
        panic!("entry is not a method");
    };
    module.entry_point = Some(main.clone());
    let bytes = module.write().expect("write module");
    Module::from_bytes(&bytes).expect("reload written module");
    let Ok(output) = run_under_dotnet(&bytes, name) else {
        eprintln!("skipping run: dotnet not installed");
        return None;
    };
    assert!(
        output.stderr.is_empty(),
        "{name} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.status.code()
}

/// A console module with a static `App.Patched.Run() -> i32` returning `7`.
/// Every patch below returns before the original runs, except the
/// fall-through test, which observes this `7`.
fn module_with_run(name: &str) -> (Module, MemberToken) {
    let mut module = Module::new(name, ModuleKind::Console, TargetRuntime::NetCore(9));
    let program = hao::dotnet_class! { &mut module =>
        static class "App".Patched {
            fn Run() -> i32 = managed {
                result: i32,
                body { return 7; },
            };
        }
    }
    .expect("declare App.Patched");
    (module, program.Run)
}

fn run_entry(module: &Module) -> hao::dotnet::entries::Entry<hao::dotnet::entries::Method> {
    module
        .find_method("App.Patched", "Run")
        .expect("App.Patched.Run")
}

/// A guard whose condition holds returns early, before the original body.
#[test]
fn a_taken_guard_returns_early() {
    let (module, main) = module_with_run("GuardTaken");
    run_entry(&module)
        .edit_body(|body| {
            body.insert_with(0, |e| {
                hao::il_emit! {
                    emitter: e,
                    result: i32,
                    body { if 1 > 0 { return 42; } },
                }
            })
        })
        .expect("Run has a body");
    if let Some(code) = run(module, &main, "GuardTaken") {
        assert_eq!(code, 42, "the guard returned early");
    }
}

/// A guard whose condition fails falls through into the original body.
#[test]
fn an_untaken_guard_falls_through() {
    let (module, main) = module_with_run("GuardFallThrough");
    run_entry(&module)
        .edit_body(|body| {
            body.insert_with(0, |e| {
                hao::il_emit! {
                    emitter: e,
                    result: i32,
                    body { if 0 > 1 { return 42; } },
                }
            })
        })
        .expect("Run has a body");
    if let Some(code) = run(module, &main, "GuardFallThrough") {
        assert_eq!(code, 7, "fell through to the original `return 7`");
    }
}

/// A spliced-in loop with its own local computes the result it returns; its
/// local takes a slot past the method's own.
#[test]
fn a_spliced_loop_with_its_own_local() {
    let (module, main) = module_with_run("SplicedLoop");
    run_entry(&module)
        .edit_body(|body| {
            body.insert_with(0, |e| {
                hao::il_emit! {
                    emitter: e,
                    result: i32,
                    body {
                        let sum: i32 = 0;
                        let i: i32 = 0;
                        while i < 10 {
                            sum += i;
                            i += 1;
                        }
                        return sum;
                    },
                }
            })
        })
        .expect("Run has a body");
    if let Some(code) = run(module, &main, "SplicedLoop") {
        assert_eq!(code, 45, "0 + 1 + .. + 9");
    }
}

/// A `return` from inside a fragment's own `try` leaves the whole method
/// (through `leave`, with the `finally` running first).
#[test]
fn a_return_from_inside_a_try() {
    let (module, main) = module_with_run("ReturnFromTry");
    run_entry(&module)
        .edit_body(|body| {
            body.insert_with(0, |e| {
                hao::il_emit! {
                    emitter: e,
                    result: i32,
                    body {
                        try {
                            return 99;
                        } finally {
                        }
                    },
                }
            })
        })
        .expect("Run has a body");
    if let Some(code) = run(module, &main, "ReturnFromTry") {
        assert_eq!(code, 99, "returned out of the try");
    }
}
