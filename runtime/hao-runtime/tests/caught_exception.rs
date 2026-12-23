#![cfg(all(feature = "coreclr", target_arch = "x86_64", unix))]

//! [`Runtime::call_with_handles_keeping_exception`] on CoreCLR: what the
//! method threw comes back as a handle to the thrown object, calls with
//! arguments on the stack and floats anywhere return and throw alike, from a
//! host thread and from a raw detour, and a detour that jumps to
//! [`Runtime::rethrow_entry`] throws the kept exception into its caller.

mod common;

use std::sync::{Mutex, OnceLock};

use common::catching::{self, entry, Prepared, Target, ASSEMBLY, BOOM, TYPE};
use hao_runtime::{
    gc_mode::CooperativeScope, Error, HandleCallArgument, HandleCallArgumentKind,
    HandleCallOutcome, HandleCallResult, HandleCallResultKind, ObjectHandle, Runtime,
};

fn runtime() -> Option<&'static Runtime> {
    static RUNTIME: OnceLock<Option<Runtime>> = OnceLock::new();
    RUNTIME
        .get_or_init(|| {
            hao_runtime::find_dotnet_root()?;
            let runtime = Runtime::coreclr().unwrap();
            runtime
                .load_assembly_bytes(ASSEMBLY, &catching::assembly(Target::CoreClr))
                .unwrap();
            Some(runtime)
        })
        .as_ref()
}

/// The tests share the assembly's static fields.
static FIELDS: Mutex<()> = Mutex::new(());

fn fields() -> std::sync::MutexGuard<'static, ()> {
    FIELDS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Calls the parameterless `method` for its integer result.
fn integer(runtime: &Runtime, method: &str) -> i64 {
    let result = unsafe {
        runtime.call_with_handles(entry(runtime, method), &[], HandleCallResultKind::Integer)
    };
    match result.unwrap() {
        HandleCallResult::Integer(value) => value as i32 as i64,
        other => panic!("expected an integer, got {other:?}"),
    }
}

/// Calls `method`, which takes `arguments` and returns nothing.
fn run(runtime: &Runtime, method: &str, arguments: &[u64]) {
    unsafe { runtime.invoke(entry(runtime, method), arguments) }.unwrap();
}

/// Fills the young generation with dead arrays, then collects and compacts,
/// which moves what survives.
fn collect(runtime: &Runtime) {
    run(runtime, "Collect", &[3]);
    run(runtime, "Compact", &[]);
}

/// `Throw(code)`, keeping what it throws.
fn throw(runtime: &Runtime, code: i64) -> hao_runtime::Result<HandleCallOutcome> {
    unsafe {
        runtime.call_with_handles_keeping_exception(
            entry(runtime, "Throw"),
            &[HandleCallArgument::Integer(code as u64)],
            HandleCallResultKind::Integer,
        )
    }
}

/// Where the handle's object is right now.
fn address_now(runtime: &Runtime, handle: &ObjectHandle) -> usize {
    assert!(runtime.suppress_gc(1 << 20).unwrap());
    let address = handle.target_address();
    runtime.resume_gc().unwrap();
    address.unwrap()
}

#[test]
fn a_thrown_exception_comes_back_as_a_handle_to_the_thrown_object() {
    let Some(runtime) = runtime() else {
        eprintln!("skipping: .NET is not installed");
        return;
    };
    let _fields = fields();
    let code_of = entry(runtime, "CodeOf");
    let is_last = entry(runtime, "IsLast");
    let same = |handle: &ObjectHandle| {
        let result = unsafe {
            runtime.call_with_handles(
                is_last,
                &[HandleCallArgument::Handle(handle)],
                HandleCallResultKind::Integer,
            )
        };
        matches!(result, Ok(HandleCallResult::Integer(value)) if value as i32 == 1)
    };

    // Dead arrays around the exception, for the compaction to move it over.
    run(runtime, "Garbage", &[512]);
    let HandleCallOutcome::Threw(caught) = throw(runtime, 41).unwrap() else {
        panic!("Throw returned");
    };
    assert_eq!(caught.type_name, BOOM);
    assert_eq!(caught.message, "boom");
    assert_eq!(
        caught.to_string(),
        format!("managed exception {BOOM}: boom")
    );
    assert!(!caught.exception.is_null());
    assert_eq!(catching::code_of(runtime, code_of, &caught.exception), 41);
    assert!(same(&caught.exception), "the handle is the thrown object");

    let before = address_now(runtime, &caught.exception);
    collect(runtime);
    let after = address_now(runtime, &caught.exception);
    eprintln!(
        "the exception was at {before:#x} and is at {after:#x} after compacting ({})",
        if before == after {
            "not moved"
        } else {
            "moved"
        }
    );
    assert_eq!(catching::code_of(runtime, code_of, &caught.exception), 41);
    assert!(same(&caught.exception));

    // Only the handle keeps it alive once the field lets go and the thread
    // has thrown something else since.
    run(runtime, "Forget", &[]);
    let other = unsafe {
        runtime.call_with_handles(
            entry(runtime, "ThrowOther"),
            &[],
            HandleCallResultKind::Nothing,
        )
    };
    assert!(matches!(other, Err(Error::Managed { .. })));
    collect(runtime);
    assert_eq!(integer(runtime, "WeakIsAlive"), 1, "held by the handle");
    drop(caught);
    collect(runtime);
    assert_eq!(
        integer(runtime, "WeakIsAlive"),
        0,
        "released with the handle"
    );
}

#[test]
fn a_call_that_returns_is_returned_and_the_plain_route_still_reports_an_error() {
    let Some(runtime) = runtime() else {
        eprintln!("skipping: .NET is not installed");
        return;
    };
    let _fields = fields();
    let hooked = entry(runtime, "Hooked");
    let returned = unsafe {
        runtime.call_with_handles_keeping_exception(
            hooked,
            &[HandleCallArgument::Integer(41)],
            HandleCallResultKind::Integer,
        )
    };
    assert!(matches!(
        returned,
        Ok(HandleCallOutcome::Returned(HandleCallResult::Integer(42)))
    ));
    let plain = unsafe {
        runtime.call_with_handles(
            entry(runtime, "Throw"),
            &[HandleCallArgument::Integer(5)],
            HandleCallResultKind::Integer,
        )
    };
    match plain {
        Err(Error::Managed { type_name, message }) => {
            assert_eq!(type_name, BOOM);
            assert_eq!(message, "boom");
        }
        other => panic!("expected the exception, got {other:?}"),
    }
    // More arguments than a call passes are refused before anything is called.
    let too_many = [HandleCallArgument::Integer(0); hao_runtime::MAX_HANDLE_CALL_ARGUMENTS + 1];
    let refused = unsafe {
        runtime.call_with_handles_keeping_exception(
            usize::MAX,
            &too_many,
            HandleCallResultKind::Nothing,
        )
    };
    assert!(matches!(
        refused,
        Err(Error::TooManyArguments { given: 17, max: 16 })
    ));
}

#[test]
fn stack_and_float_arguments_arrive_and_every_result_kind_returns_or_throws() {
    let Some(runtime) = runtime() else {
        eprintln!("skipping: .NET is not installed");
        return;
    };
    let _fields = fields();
    let item = catching::item(runtime);
    let code_of = entry(runtime, "CodeOf");
    let last_void = entry(runtime, "GetLastVoid");
    for prepared in catching::prepare(runtime) {
        for seed in [0, 7, -1234] {
            catching::check(runtime, &prepared, seed, &item, code_of, Some(last_void))
                .unwrap_or_else(|wrong| panic!("{wrong}"));
        }
    }
}

#[test]
fn several_threads_keep_their_own_exceptions() {
    let Some(runtime) = runtime() else {
        eprintln!("skipping: .NET is not installed");
        return;
    };
    let _fields = fields();
    let prepared = catching::prepare(runtime);
    let code_of = entry(runtime, "CodeOf");
    let throw_entry = entry(runtime, "Throw");
    std::thread::scope(|scope| {
        let threads: Vec<_> = (0..4i64)
            .map(|thread| {
                let prepared = &prepared;
                scope.spawn(move || {
                    let item = catching::item(runtime);
                    let mut kept = Vec::new();
                    for round in 0..40i64 {
                        let seed = thread * 1000 + round;
                        for shape in prepared {
                            catching::check(runtime, shape, seed, &item, code_of, None)?;
                        }
                        let thrown = unsafe {
                            runtime.call_with_handles_keeping_exception(
                                throw_entry,
                                &[HandleCallArgument::Integer(seed as u64)],
                                HandleCallResultKind::Integer,
                            )
                        };
                        match thrown {
                            Ok(HandleCallOutcome::Threw(caught)) => kept.push((seed, caught)),
                            other => return Err(format!("Throw gave {other:?}")),
                        }
                    }
                    // Each kept exception is still the one this thread caught.
                    for (seed, caught) in &kept {
                        let code = catching::code_of(runtime, code_of, &caught.exception);
                        if code as i64 != *seed {
                            return Err(format!("kept code {code}, thrown with {seed}"));
                        }
                    }
                    Ok(())
                })
            })
            .collect();
        for thread in threads {
            thread
                .join()
                .unwrap()
                .unwrap_or_else(|wrong| panic!("{wrong}"));
        }
    });
}

/// Runs the calling test alone in a child process and asserts that it passes
/// there, so that a crash is observed rather than suffered. Returns `false`
/// in the parent, which is then done, and `true` in the child. The child's
/// runtime is started with `environment`.
fn in_child(test: &str, environment: &[(&str, &str)]) -> bool {
    const IN_CHILD: &str = "HAO_CAUGHT_EXCEPTION_CHILD";
    if std::env::var_os(IN_CHILD).is_some() {
        return true;
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture"])
        .env(IN_CHILD, "1")
        .envs(environment.iter().copied())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{test} failed in its own process ({:?}):\n{}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    false
}

/// What a detour's assembly does once its Rust half has returned.
#[repr(C)]
struct Verdict {
    /// 0 to return `result`; otherwise where to jump with `argument` as the
    /// first argument.
    jump_to: usize,
    argument: isize,
    result: i64,
}

/// What the detours need that they cannot look up: the shapes' methods, the
/// helpers, an object to pass.
struct ForDetour {
    prepared: Vec<Prepared>,
    code_of: usize,
    last_void: usize,
    item: ObjectHandle,
}

static FOR_DETOUR: OnceLock<ForDetour> = OnceLock::new();
/// What went wrong in the detour's own checks, if anything did.
static DETOUR_FAILURES: Mutex<Vec<String>> = Mutex::new(Vec::new());

// SAFETY: the handle in it is only used through `&`, by the calls.
unsafe impl Sync for ForDetour {}
unsafe impl Send for ForDetour {}

/// The Rust half of the detour over `Hooked(long)`: calls the original
/// code, keeping what it throws, and says what to do with the outcome.
unsafe extern "C" fn on_hooked(value: i64, original: usize, verdict: *mut Verdict) {
    // SAFETY: managed code jumped to the detour with no transition.
    let _mode = unsafe { CooperativeScope::enter() };
    let runtime = runtime().unwrap();
    let mut failures = Vec::new();
    // Every shape, from cooperative mode, on the first call only.
    if value == 100 {
        let for_detour = FOR_DETOUR.get().unwrap();
        for prepared in &for_detour.prepared {
            let checked = catching::check(
                runtime,
                prepared,
                3,
                &for_detour.item,
                for_detour.code_of,
                Some(for_detour.last_void),
            );
            failures.extend(checked.err());
        }
    }
    // SAFETY: `original` is `Hooked`'s code, a `long M(long)`.
    let outcome = unsafe {
        runtime.call_with_handles_keeping_exception(
            original,
            &[HandleCallArgument::Integer(value as u64)],
            HandleCallResultKind::Integer,
        )
    };
    let decided = match outcome {
        Ok(HandleCallOutcome::Returned(HandleCallResult::Integer(result))) => Verdict {
            jump_to: 0,
            argument: 0,
            // The detour's own mark on the result.
            result: result as i64 + 1000,
        },
        // Every other exception goes by way of the address that needs no
        // argument.
        Ok(HandleCallOutcome::Threw(caught)) if value % 2 == 0 => {
            match caught.rethrow_on_resume() {
                Ok(address) => Verdict {
                    jump_to: address,
                    argument: 0,
                    result: 0,
                },
                Err(error) => {
                    failures.push(format!("nowhere to resume: {error}"));
                    Verdict {
                        jump_to: 0,
                        argument: 0,
                        result: -4,
                    }
                }
            }
        }
        Ok(HandleCallOutcome::Threw(caught)) => match runtime.rethrow_entry() {
            Ok(entry) => Verdict {
                jump_to: entry,
                argument: caught.into_rethrow_argument(),
                result: 0,
            },
            Err(error) => {
                failures.push(format!("no rethrow entry: {error}"));
                Verdict {
                    jump_to: 0,
                    argument: 0,
                    result: -2,
                }
            }
        },
        other => {
            failures.push(format!("the original gave {other:?}"));
            Verdict {
                jump_to: 0,
                argument: 0,
                result: -3,
            }
        }
    };
    DETOUR_FAILURES.lock().unwrap().extend(failures);
    // SAFETY: the detour's assembly passes a slot of its frame.
    unsafe { verdict.write(decided) };
}

/// The detour patched over `Hooked`: entered by a jump from the method's
/// first instruction, with the original code's address in `r10`. It calls
/// [`on_hooked`] on a frame of its own, takes that frame down again, and
/// then either returns the result to `Hooked`'s caller or jumps to the
/// rethrow entry with the caller's return address back on top of the stack.
#[unsafe(naked)]
unsafe extern "C" fn hooked_detour() {
    core::arch::naked_asm!(
        "sub rsp, 40",
        "mov rsi, r10",
        "mov rdx, rsp",
        "call {on_hooked}",
        "mov rcx, [rsp]",
        "mov rdi, [rsp + 8]",
        "mov rax, [rsp + 16]",
        "add rsp, 40",
        "test rcx, rcx",
        "jz 2f",
        "jmp rcx",
        "2:",
        "ret",
        on_hooked = sym on_hooked,
    )
}

/// Hooks `Hooked` with the detour, after preparing everything its Rust half
/// uses in cooperative mode.
fn hook(runtime: &'static Runtime) -> hao_runtime::MethodHook {
    runtime.warm_try_call().unwrap();
    let prepared = catching::prepare(runtime);
    let item = catching::item(runtime);
    let code_of = entry(runtime, "CodeOf");
    let last_void = entry(runtime, "GetLastVoid");
    // Once outside managed code, which generates each shape's helper.
    for shape in &prepared {
        catching::check(runtime, shape, 1, &item, code_of, Some(last_void)).unwrap();
    }
    // The shape of the detour's call of the original.
    runtime
        .warm_handle_call(
            &[HandleCallArgumentKind::Integer],
            HandleCallResultKind::Integer,
        )
        .unwrap();
    runtime.prepare_rethrow().unwrap();
    FOR_DETOUR
        .set(ForDetour {
            prepared,
            code_of,
            last_void,
            item,
        })
        .unwrap_or_else(|_| panic!("hooked twice"));
    // SAFETY: the detour keeps `Hooked`'s signature and stays alive.
    unsafe {
        runtime.hook_method_raw(
            ASSEMBLY,
            TYPE,
            "Hooked",
            hooked_detour as *const () as *mut u8,
        )
    }
    .unwrap()
}

#[test]
fn a_detour_rethrows_what_the_original_threw_into_the_hooked_methods_caller() {
    rethrow_into_the_caller(
        "a_detour_rethrows_what_the_original_threw_into_the_hooked_methods_caller",
        &[],
    );
}

/// The caller and the hooked method are optimized code from the start.
#[test]
fn a_detour_rethrows_into_an_optimized_caller() {
    rethrow_into_the_caller(
        "a_detour_rethrows_into_an_optimized_caller",
        &[("DOTNET_TieredCompilation", "0")],
    );
}

/// The runtime unwinds with its older exception handling, where it has both.
#[test]
fn a_detour_rethrows_under_the_older_exception_handling() {
    rethrow_into_the_caller(
        "a_detour_rethrows_under_the_older_exception_handling",
        &[("DOTNET_LegacyExceptionHandling", "1")],
    );
}

/// Hooks `Hooked` in a child process started with `environment` and checks
/// what `CallHooked` gets back from it and catches from it.
fn rethrow_into_the_caller(test: &str, environment: &[(&str, &str)]) {
    if runtime().is_none() {
        eprintln!("skipping: .NET is not installed");
        return;
    }
    if !in_child(test, environment) {
        return;
    }
    let runtime = runtime().unwrap();
    let call_hooked = entry(runtime, "CallHooked");
    let _hook = hook(runtime);

    // The original returns: the detour's result reaches the caller.
    let returned = unsafe { runtime.invoke(call_hooked, &[100]) }.unwrap() as i64;
    let failures = std::mem::take(&mut *DETOUR_FAILURES.lock().unwrap());
    assert!(failures.is_empty(), "in the detour: {failures:#?}");
    assert_eq!(returned, 1101);

    // The original throws: the caller's `catch` gets that exception, once.
    for round in 0..50u64 {
        run(runtime, "Forget", &[]);
        let code = -5 - round as i64;
        let runs = integer(runtime, "GetRuns");
        let caught = unsafe { runtime.invoke(call_hooked, &[code as u64]) }.unwrap() as i64;
        assert_eq!(caught, -1, "the caller's catch ran");
        assert_eq!(
            integer(runtime, "GetRuns"),
            runs + 1,
            "the original ran once"
        );
        assert_eq!(
            integer(runtime, "CaughtIsLast"),
            1,
            "the caller caught the object the original threw"
        );
        let trace = unsafe {
            runtime.call_with_handles(
                entry(runtime, "GetTrace"),
                &[],
                HandleCallResultKind::String,
            )
        };
        let Ok(HandleCallResult::String(Some(trace))) = trace else {
            panic!("no stack trace: {trace:?}");
        };
        if round == 0 {
            eprintln!("the caller saw:\n{trace}");
        }
        for frame in [
            "Catching.Ops.Fail",
            "Catching.Ops.Throw",
            "Catching.Ops.Hooked",
        ] {
            assert!(trace.contains(frame), "{frame} is not in:\n{trace}");
        }
        if round % 10 == 0 {
            collect(runtime);
        }
    }
    let failures = std::mem::take(&mut *DETOUR_FAILURES.lock().unwrap());
    assert!(failures.is_empty(), "in the detour: {failures:#?}");

    // The entry freed each handle: nothing but the fields held the last one.
    run(runtime, "Forget", &[]);
    let other = unsafe {
        runtime.call_with_handles(
            entry(runtime, "ThrowOther"),
            &[],
            HandleCallResultKind::Nothing,
        )
    };
    assert!(matches!(other, Err(Error::Managed { .. })));
    collect(runtime);
    assert_eq!(integer(runtime, "WeakIsAlive"), 0, "the handle was freed");
}
