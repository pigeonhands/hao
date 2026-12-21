//! The `Emitter` exception-handling wrappers (`try_finally`, `try_fault`,
//! `try_filter`) proven by execution. Each test builds a console `Main` that
//! returns an exit code which is only correct if the handler ran, writes the
//! module, reloads it, then runs it under `dotnet` (skipped when the runtime is
//! absent). A malformed exception-clause table would be rejected by the CLR at
//! JIT time with a non-empty stderr, so even the normal-path test validates the
//! emitted region structure.

use hao::dotnet::entries::well_known::SystemType;
use hao::dotnet::entries::TypeDefOrRef;
use hao::dotnet::il::{Emitter, OpCode};
use hao::prelude::*;
use hao::testing::run_under_dotnet;

/// Build a console `Main` returning `int` from `build` (given a fresh emitter
/// and a `System.Object` token for catch clauses), run it under `dotnet`, and
/// return the process exit code (`None` when `dotnet` is not installed).
fn run_main(build: impl FnOnce(&mut Emitter, TypeDefOrRef), name: &str) -> Option<i32> {
    let mut module = Module::new(name, ModuleKind::Console, TargetRuntime::NetCore(9));
    let object = module.corlib_type(SystemType::Object).unwrap();
    let body = Emitter::build(|e| build(e, object.clone()));

    let program = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
        "",
        "Program",
        Some(object),
    ));
    let main = program.add_method(Method::new(
        MethodFlags::Public | MethodFlags::Static,
        "Main",
        MethodSig::new_static(TypeSig::INT32, vec![]),
    ));
    main.get_mut().body = Some(body);
    module.entry_point = Some(main);

    let bytes = module.write().expect("write module");
    // The written image must parse back before it is run.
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

#[test]
fn try_finally_runs_on_the_normal_path() {
    // flag = 3 in the try, then 7 in the finally; the finally wins.
    let code = run_main(
        |e, _object| {
            let flag = e.declare_local(TypeSig::INT32);
            e.try_finally(
                |e| {
                    e.ldc_i4(3).stloc(flag);
                },
                |e| {
                    e.ldc_i4(7).stloc(flag);
                },
            );
            e.ldloc(flag).op(OpCode::Ret);
        },
        "TryFinallyNormal",
    );
    assert!(code == Some(7) || code.is_none(), "exit code was {code:?}");
}

#[test]
fn try_finally_runs_while_an_exception_unwinds() {
    // The try throws (ldnull; throw -> NullReferenceException); the finally must
    // still run (flag = 5) as the exception unwinds to the outer catch.
    let code = run_main(
        |e, object| {
            let flag = e.declare_local(TypeSig::INT32);
            e.try_catch(
                object,
                |e| {
                    e.try_finally(
                        |e| {
                            e.op(OpCode::Ldnull).op(OpCode::Throw);
                        },
                        |e| {
                            e.ldc_i4(5).stloc(flag);
                        },
                    );
                },
                |e| {
                    e.pop();
                },
            );
            e.ldloc(flag).op(OpCode::Ret);
        },
        "TryFinallyThrow",
    );
    assert!(code == Some(5) || code.is_none(), "exit code was {code:?}");
}

#[test]
fn try_fault_runs_only_when_an_exception_unwinds() {
    // The fault handler (flag = 9) runs because the try throws; an outer catch
    // then swallows the re-raised exception.
    let code = run_main(
        |e, object| {
            let flag = e.declare_local(TypeSig::INT32);
            e.try_catch(
                object,
                |e| {
                    e.try_fault(
                        |e| {
                            e.op(OpCode::Ldnull).op(OpCode::Throw);
                        },
                        |e| {
                            e.ldc_i4(9).stloc(flag);
                        },
                    );
                },
                |e| {
                    e.pop();
                },
            );
            e.ldloc(flag).op(OpCode::Ret);
        },
        "TryFaultThrow",
    );
    assert!(code == Some(9) || code.is_none(), "exit code was {code:?}");
}

#[test]
fn try_filter_runs_the_handler_when_the_filter_accepts() {
    // The try throws; the filter accepts (leaves 1), so the handler runs and
    // sets flag = 11.
    let code = run_main(
        |e, _object| {
            let flag = e.declare_local(TypeSig::INT32);
            e.try_filter(
                |e| {
                    e.op(OpCode::Ldnull).op(OpCode::Throw);
                },
                |e| {
                    e.pop().ldc_i4(1);
                },
                |e| {
                    e.pop().ldc_i4(11).stloc(flag);
                },
            );
            e.ldloc(flag).op(OpCode::Ret);
        },
        "TryFilterAccept",
    );
    assert!(code == Some(11) || code.is_none(), "exit code was {code:?}");
}
