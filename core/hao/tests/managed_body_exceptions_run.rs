//! The `managed_body!` exception and loop-exit statements (`try` / `catch` /
//! `finally` / `fault`, `throw`, `break`) and the operand forms of comparisons
//! and compound assignments, proven by execution: each test builds a console
//! module whose `Main` computes an exit code that is only right when the
//! statements behave, on the path with no exception and on the path with one,
//! then runs it under `dotnet` (skipped when the runtime is absent).

use hao::dotnet::il::MemberToken;
use hao::prelude::well_known::{
    ArgumentExceptionMethod, ExceptionMethod, InvalidOperationExceptionMethod, StringMethod,
    SystemType,
};
use hao::prelude::*;
use hao::testing::run_under_dotnet;

/// Make `main` the entry point, write the module, and run it under `dotnet`,
/// returning the process exit code (`None` when `dotnet` is not installed).
fn run(mut module: Module, main: &MemberToken, name: &str) -> Option<i32> {
    let MemberToken::Method(main) = main else {
        panic!("Main is not a method definition");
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

fn console(name: &str) -> Module {
    Module::new(name, ModuleKind::Console, TargetRuntime::NetCore(9))
}

/// A `try` that does not throw skips its handlers; one that throws runs the
/// first clause whose type matches, with the exception bound to its local.
#[test]
fn catch_clauses_pick_the_thrown_type() {
    let mut module = console("CatchClauses");
    let program = hao::dotnet_class! { &mut module =>
        static class "App".Program {
            fn Main() -> i32 = managed {
                import {
                    class SystemType::Exception;
                    class SystemType::ArgumentException {
                        ArgumentExceptionMethod::NewMessage,
                    }
                    class SystemType::InvalidOperationException {
                        InvalidOperationExceptionMethod::NewMessage,
                    }
                    virtual message_of = ExceptionMethod::GetMessage;
                    instance length_of = StringMethod::GetLength;
                }
                body {
                    let code: i32 = 0;
                    try {
                        code += 1;
                    } catch (Exception) {
                        code += 100;
                    }
                    try {
                        let failure: InvalidOperationException =
                            new InvalidOperationException("four");
                        throw failure;
                    } catch (ArgumentException) {
                        code += 100;
                    } catch (InvalidOperationException) |caught| {
                        let message: string = caught.message_of();
                        let length: i32 = message.length_of();
                        code += length;
                    } catch (Exception) {
                        code += 100;
                    }
                    try {
                        let failure: ArgumentException = new ArgumentException("first");
                        throw failure;
                    } catch (ArgumentException) {
                        code += 20;
                    } catch (Exception) {
                        code += 100;
                    }
                    return code;
                },
            };
        }
    }
    .unwrap();
    // 1 (no exception) + 4 (the message length) + 20 (the first matching clause).
    if let Some(code) = run(module, &program.Main, "CatchClauses") {
        assert_eq!(code, 25);
    }
}

/// A `finally` block runs when its `try` completes, when an exception leaves
/// it, and when a `return` leaves it; a `fault` block only for an exception.
#[test]
fn finally_always_runs_and_fault_only_on_an_exception() {
    let mut module = console("Cleanup");
    let program = hao::dotnet_class! { &mut module =>
        static class "App".Program {
            fn Guarded(fail: i32) -> i32 = managed {
                import {
                    class SystemType::Exception { ExceptionMethod::NewMessage }
                }
                body {
                    let code: i32 = 0;
                    try {
                        try {
                            try {
                                if fail == 1 {
                                    let failure: Exception = new Exception("failed");
                                    throw failure;
                                }
                                code += 1;
                            } fault {
                                code += 40;
                            }
                        } finally {
                            code += 10;
                        }
                    } catch (Exception) {
                        code += 100;
                    }
                    return code;
                },
            };
            fn Early() -> i32 = managed {
                body {
                    let cell: [i32] = array(1);
                    try {
                        try {
                            return 99;
                        } finally {
                            cell[0] = 7;
                        }
                    } finally {
                        // The value returned above is replaced only here.
                        result = cell[0];
                    }
                },
            };
            fn Main() -> i32 = managed {
                methods { guarded: static Guarded, early: static Early },
                body {
                    let normal: i32 = guarded(0);
                    let thrown: i32 = guarded(1);
                    let returned: i32 = early();
                    let code: i32 = normal + thrown;
                    code += returned;
                    return code;
                },
            };
        }
    }
    .unwrap();
    // 11 (try + finally) + 150 (fault + finally + catch) + 7 (both finally
    // blocks ran before the return completed).
    if let Some(code) = run(module, &program.Main, "Cleanup") {
        assert_eq!(code, 168);
    }
}

/// `break;` and `continue;` inside a `try` leave it through its `finally`,
/// and a bare `throw;` hands the exception to the enclosing `try`.
#[test]
fn loop_exits_and_rethrow_cross_protected_blocks() {
    let mut module = console("LoopExits");
    let program = hao::dotnet_class! { &mut module =>
        static class "App".Program {
            fn Main() -> i32 = managed {
                import {
                    class SystemType::Exception { ExceptionMethod::NewMessage }
                }
                body {
                    let code: i32 = 0;
                    let i: i32 = 0;
                    loop {
                        i += 1;
                        try {
                            if i == 2 {
                                continue;
                            }
                            if i > 4 {
                                break;
                            }
                            if i == 3 {
                                let failure: Exception = new Exception("three");
                                throw failure;
                            }
                            code += 1;
                        } catch (Exception) {
                            code += 100;
                        } finally {
                            code += 10;
                        }
                    }
                    try {
                        try {
                            let failure: Exception = new Exception("again");
                            throw failure;
                        } catch (Exception) {
                            code += 3;
                            throw;
                        }
                    } catch (Exception) |outer| {
                        _ = outer;
                        code += 4;
                    }
                    let n: i32 = 0;
                    while n < 100 {
                        n += 1;
                        if n == 5 {
                            break;
                        }
                    }
                    let numbers: [i32] = array(3);
                    numbers[0] = 2;
                    numbers[1] = 0;
                    numbers[2] = 50;
                    for x: i32 in numbers {
                        if x == 0 {
                            break;
                        }
                        n += x;
                    }
                    code += n;
                    return code;
                },
            };
        }
    }
    .unwrap();
    // The loop: 2 (iterations 1 and 4) + 100 (the catch on 3) + 50 (the
    // finally, five times). The rethrow: 3 + 4. The counted loops: 5 + 2.
    if let Some(code) = run(module, &program.Main, "LoopExits") {
        assert_eq!(code, 166);
    }
}

/// A comparison takes a literal or `null` on either side, and `/=`, `%=`,
/// `<<=` and `>>=` assign like the other compound operators.
#[test]
fn operand_comparisons_and_compound_assignments() {
    let mut module = console("Operands");
    let program = hao::dotnet_class! { &mut module =>
        static class "App".Program {
            fn Main() -> i32 = managed {
                body {
                    let x: i32 = 100;
                    x /= 7;
                    x %= 5;
                    x <<= 3;
                    x >>= 1;
                    let n: i32 = 0;
                    while n < 5 {
                        n += 1;
                    }
                    if 3 <= n && n != 4 {
                        x += n;
                    }
                    let nothing: object = null;
                    if nothing == null {
                        x += 100;
                    }
                    let big: u32 = 4000000000;
                    big >>= 28;
                    if big == 14 {
                        x += 2;
                    }
                    return x;
                },
            };
        }
    }
    .unwrap();
    // ((100 / 7) % 5 << 3) >> 1 = 16, + 5, + 100, + 2.
    if let Some(code) = run(module, &program.Main, "Operands") {
        assert_eq!(code, 123);
    }
}
