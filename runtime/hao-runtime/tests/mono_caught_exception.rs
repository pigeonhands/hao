#![cfg(all(feature = "mono", target_arch = "x86_64", unix))]

//! [`Runtime::call_with_handles_keeping_exception`] on Mono: what the method
//! threw comes back as a handle to the thrown object, calls with arguments
//! on the stack and floats anywhere return and throw alike, a reflective
//! invoke keeps its exception too, and native code that managed code called
//! throws a kept exception into its caller by jumping to
//! [`Runtime::rethrow_entry`].

mod common;

use std::sync::{Mutex, OnceLock};

use common::catching::{self, entry, Target, ASSEMBLY, BOOM, TYPE};
use hao_runtime::{
    caught_exception::InvokeMethodOutcome, Error, HandleCallArgument, HandleCallOutcome,
    HandleCallResult, HandleCallResultKind, InvokeArg, MonoOptions, ObjectHandle, Runtime,
};

/// Starts the system Mono and loads the test assembly, or returns `None`
/// after printing a skip notice where no Mono is installed.
fn runtime() -> Option<&'static Runtime> {
    static RUNTIME: OnceLock<Option<Runtime>> = OnceLock::new();
    RUNTIME
        .get_or_init(|| match Runtime::mono(&MonoOptions::default()) {
            Ok(runtime) => {
                runtime
                    .load_assembly_bytes(ASSEMBLY, &catching::assembly(Target::Mono))
                    .unwrap();
                Some(runtime)
            }
            Err(error) => {
                eprintln!("skipping: {error}");
                None
            }
        })
        .as_ref()
}

/// The tests share the assembly's static fields, and take turns with them.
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

/// Fills the nursery with dead arrays and collects, which moves what
/// survives out of it.
fn collect(runtime: &Runtime) {
    run(runtime, "Garbage", &[512]);
    run(runtime, "Collect", &[3]);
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

#[test]
fn a_thrown_exception_comes_back_as_a_handle_to_the_thrown_object() {
    let _fields = fields();
    let Some(runtime) = runtime() else { return };
    let code_of = entry(runtime, "CodeOf");
    let is_last = entry(runtime, "IsLast");
    // On a thread of its own: the collector takes anything on a live
    // thread's stack that looks like the exception's address for a
    // reference to it, and this thread's stack is gone when it has ended.
    std::thread::spawn(move || {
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
        let HandleCallOutcome::Threw(caught) = throw(runtime, 41).unwrap() else {
            panic!("Throw returned");
        };
        assert_eq!(caught.type_name, BOOM);
        assert_eq!(caught.message, "boom");
        assert!(!caught.exception.is_null());
        assert_eq!(catching::code_of(runtime, code_of, &caught.exception), 41);
        assert!(same(&caught.exception), "the handle is the thrown object");

        let before = caught.exception.target_address().unwrap();
        collect(runtime);
        let after = caught.exception.target_address().unwrap();
        eprintln!(
            "the exception was at {before:#x} and is at {after:#x} after collecting ({})",
            if before == after {
                "not moved"
            } else {
                "moved"
            }
        );
        assert_eq!(catching::code_of(runtime, code_of, &caught.exception), 41);
        assert!(same(&caught.exception));

        run(runtime, "Forget", &[]);
        collect(runtime);
        assert_eq!(integer(runtime, "WeakIsAlive"), 1, "held by the handle");
        drop(caught);
    })
    .join()
    .unwrap();
    collect(runtime);
    assert_eq!(
        integer(runtime, "WeakIsAlive"),
        0,
        "released with the handle"
    );
}

#[test]
fn a_call_that_returns_is_returned_and_too_many_arguments_are_refused() {
    let _fields = fields();
    let Some(runtime) = runtime() else { return };
    let returned = unsafe {
        runtime.call_with_handles_keeping_exception(
            entry(runtime, "Hooked"),
            &[HandleCallArgument::Integer(41)],
            HandleCallResultKind::Integer,
        )
    };
    assert!(matches!(
        returned,
        Ok(HandleCallOutcome::Returned(HandleCallResult::Integer(42)))
    ));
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
    let _fields = fields();
    let Some(runtime) = runtime() else { return };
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
    let _fields = fields();
    let Some(runtime) = runtime() else { return };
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

/// `Catching.Pair { Count, Weight }` as the bytes a by-value argument is.
fn pair(count: i64, weight: f64) -> Vec<u8> {
    let mut bytes = count.to_ne_bytes().to_vec();
    bytes.extend_from_slice(&weight.to_ne_bytes());
    bytes
}

#[test]
fn a_reflective_invoke_passes_a_struct_by_value_and_keeps_what_the_method_throws() {
    let _fields = fields();
    let Some(runtime) = runtime() else { return };
    let code_of = entry(runtime, "CodeOf");
    let pair = pair(7, 2.5);
    let arguments = [InvokeArg::Value(&pair), InvokeArg::I32(3)];

    let take_pair = runtime
        .method_handle(ASSEMBLY, TYPE, "TakePair", 2, &[])
        .unwrap();
    let returned =
        unsafe { runtime.invoke_method_keeping_exception(take_pair, 0, &arguments) }.unwrap();
    let InvokeMethodOutcome::Returned(boxed) = returned else {
        panic!("TakePair threw: {returned:?}");
    };
    // 7 * 3 + (long)2.5
    let unboxed = unsafe { runtime.unbox(boxed) }.unwrap();
    assert_eq!(unsafe { (unboxed as *const i64).read() }, 23);

    let take_pair_throws = runtime
        .method_handle(ASSEMBLY, TYPE, "TakePairThrows", 2, &[])
        .unwrap();
    let thrown =
        unsafe { runtime.invoke_method_keeping_exception(take_pair_throws, 0, &arguments) }
            .unwrap();
    let InvokeMethodOutcome::Threw(caught) = thrown else {
        panic!("TakePairThrows returned: {thrown:?}");
    };
    assert_eq!(caught.type_name, BOOM);
    assert_eq!(caught.message, "TakePair");
    assert_eq!(catching::code_of(runtime, code_of, &caught.exception), 23);
    collect(runtime);
    assert_eq!(catching::code_of(runtime, code_of, &caught.exception), 23);

    // The plain invoke still reports the exception as an error.
    let plain = unsafe { runtime.invoke_method(take_pair_throws, 0, &arguments) };
    assert!(
        matches!(&plain, Err(Error::Managed { type_name, message })
            if type_name == BOOM && message == "TakePair"),
        "{plain:?}"
    );
}

/// What the native code in place of a managed method does once its Rust half has
/// returned.
#[repr(C)]
struct Verdict {
    /// 0 to return `result`; otherwise where to jump with `argument` as the
    /// first argument.
    jump_to: usize,
    argument: isize,
    result: i64,
}

/// `Hooked`'s compiled code.
static HOOKED: OnceLock<usize> = OnceLock::new();
/// What went wrong in that code's own checks, if anything did.
static FAILURES: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// `jmp qword ptr [rip+0]` and the address it reads.
const JUMP_LEN: usize = 14;

/// The first bytes of `Hooked`'s code while a jump to
/// [`called_from_managed_code`] is patched over them.
static UNPATCHED: Mutex<Option<[u8; JUMP_LEN]>> = Mutex::new(None);

/// Patches the jump over `Hooked`, and returns what it replaced.
fn patch_hooked() -> [u8; JUMP_LEN] {
    let mut jump = [0u8; JUMP_LEN];
    jump[..2].copy_from_slice(&[0xff, 0x25]);
    let target = called_from_managed_code as *const () as usize;
    jump[6..].copy_from_slice(&target.to_le_bytes());
    // SAFETY: Mono leaves its code writable, `Hooked` is longer than the
    // jump, and only this thread calls it.
    unsafe {
        let code = *HOOKED.get().unwrap() as *mut [u8; JUMP_LEN];
        code.replace(jump)
    }
}

/// Runs `call_original` with the jump, if there is one, taken off `Hooked`.
fn unpatched<R>(call_original: impl FnOnce() -> R) -> R {
    let mut patched = UNPATCHED.lock().unwrap();
    if let Some(original) = patched.take() {
        // SAFETY: as in `patch_hooked`.
        unsafe { (*HOOKED.get().unwrap() as *mut [u8; JUMP_LEN]).write(original) };
        let returned = call_original();
        *patched = Some(patch_hooked());
        returned
    } else {
        call_original()
    }
}

/// The Rust half of the code that runs in place of a managed `long M(long)`,
/// called by `CallThrough` or patched over `Hooked`: calls `Hooked`, keeping what it throws, and says what to
/// do with the outcome.
unsafe extern "C" fn on_called(value: i64, verdict: *mut Verdict) {
    let runtime = runtime().unwrap();
    let mut failures = Vec::new();
    // SAFETY: `Hooked` is a `long M(long)`.
    let outcome = unpatched(|| unsafe {
        runtime.call_with_handles_keeping_exception(
            *HOOKED.get().unwrap(),
            &[HandleCallArgument::Integer(value as u64)],
            HandleCallResultKind::Integer,
        )
    });
    let decided = match outcome {
        Ok(HandleCallOutcome::Returned(HandleCallResult::Integer(result))) => Verdict {
            jump_to: 0,
            argument: 0,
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
            failures.push(format!("Hooked gave {other:?}"));
            Verdict {
                jump_to: 0,
                argument: 0,
                result: -3,
            }
        }
    };
    FAILURES.lock().unwrap().extend(failures);
    // SAFETY: the assembly below passes a slot of its frame.
    unsafe { verdict.write(decided) };
}

/// Native code entered from managed code as a detour over a compiled method
/// is: by a managed call, with no transition, the managed caller's return
/// address on top of the stack. It calls [`on_called`] on a frame of its
/// own, takes that frame down again, and then either returns the result or
/// jumps to the rethrow entry.
#[unsafe(naked)]
unsafe extern "C" fn called_from_managed_code() {
    core::arch::naked_asm!(
        "sub rsp, 40",
        "mov rsi, rsp",
        "call {on_called}",
        "mov rcx, [rsp]",
        "mov rdi, [rsp + 8]",
        "mov rax, [rsp + 16]",
        "add rsp, 40",
        "test rcx, rcx",
        "jz 2f",
        "jmp rcx",
        "2:",
        "ret",
        on_called = sym on_called,
    )
}

#[test]
fn native_code_rethrows_what_a_method_threw_into_its_managed_caller() {
    const IN_CHILD: &str = "HAO_MONO_CAUGHT_EXCEPTION_CHILD";
    const TEST: &str = "native_code_rethrows_what_a_method_threw_into_its_managed_caller";
    let _fields = fields();
    if runtime().is_none() {
        return;
    }
    if std::env::var_os(IN_CHILD).is_none() {
        // In a process of its own, so that a crash is observed, not suffered.
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", TEST, "--nocapture"])
            .env(IN_CHILD, "1")
            .env("MONO_CRASH_NOFILE", "1")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{TEST} failed in its own process ({:?}):\n{}\n{}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }
    let runtime = runtime().unwrap();
    let call_through = entry(runtime, "CallThrough");
    let call_hooked = entry(runtime, "CallHooked");
    HOOKED.set(entry(runtime, "Hooked")).unwrap();
    runtime.prepare_rethrow().unwrap();
    let native = called_from_managed_code as *const () as u64;

    // Entered by a managed call of its address.
    rethrows_into_the_caller(runtime, &|value| unsafe {
        runtime.invoke(call_through, &[native, value as u64])
    });
    // Entered by a jump from the start of `Hooked`'s compiled code.
    unsafe { runtime.invoke(call_hooked, &[1]) }.unwrap();
    *UNPATCHED.lock().unwrap() = Some(patch_hooked());
    rethrows_into_the_caller(runtime, &|value| unsafe {
        runtime.invoke(call_hooked, &[value as u64])
    });
}

/// Checks what the managed caller behind `call` gets back from the native
/// code and catches from it.
fn rethrows_into_the_caller(
    runtime: &'static Runtime,
    call: &(dyn Fn(i64) -> hao_runtime::Result<u64> + Sync),
) {
    let no_failures = || {
        let failures = std::mem::take(&mut *FAILURES.lock().unwrap());
        assert!(failures.is_empty(), "in the native code: {failures:#?}");
    };
    // `Hooked` returns: the native code's result reaches the caller.
    let returned = call(100).unwrap() as i64;
    no_failures();
    assert_eq!(returned, 1101);

    // `Hooked` throws: the caller's `catch` gets that exception, once. On a
    // thread of its own, so that no address left on its stack keeps the last
    // exception alive afterwards.
    let rounds = || {
        for round in 0..50i64 {
            run(runtime, "Forget", &[]);
            let runs = integer(runtime, "GetRuns");
            let caught = call(-5 - round).unwrap();
            assert_eq!(caught as i64, -1, "the caller's catch ran");
            assert_eq!(
                integer(runtime, "GetRuns"),
                runs + 1,
                "the original ran once"
            );
            assert_eq!(
                integer(runtime, "CaughtIsLast"),
                1,
                "the caller caught the object the method threw"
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
    };
    std::thread::scope(|scope| scope.spawn(rounds).join().unwrap());
    no_failures();
    run(runtime, "Forget", &[]);
    collect(runtime);
    assert_eq!(integer(runtime, "WeakIsAlive"), 0, "the handle was freed");
}
