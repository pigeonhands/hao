#![cfg(any(all(feature = "coreclr", target_arch = "x86_64"), feature = "mono"))]

//! A handle shared by several owners keeps its object alive until the last
//! of them is dropped, wherever that is, and is freed by the main thread or
//! by `free_pending_handles`.

mod common;

use common::objects::{collect, entry, load, text, Target};
use hao_runtime::{
    free_handles_on, free_pending_handles, MainThreadQueue, Runtime, SharedObjectHandle,
};

static QUEUE: MainThreadQueue = MainThreadQueue::new();

/// Whether the object last passed to `Watch` is alive.
fn watched_is_alive(runtime: &Runtime) -> bool {
    // SAFETY: `int WatchedIsAlive()` is static.
    unsafe { runtime.invoke(entry(runtime, "WatchedIsAlive"), &[]) }.unwrap() as i32 == 1
}

/// A shared handle to a new string whose life `watched_is_alive` reports.
/// Made on a thread that ends, so no address is left on this one's stack.
fn watched(runtime: &Runtime) -> SharedObjectHandle {
    std::thread::scope(|scope| {
        let made = scope.spawn(|| {
            let object = text(runtime);
            // SAFETY: `void Watch(object)` is static.
            unsafe { runtime.call_on_handle(entry(runtime, "Watch"), &object, &[]) }.unwrap();
            SharedObjectHandle::from(object)
        });
        made.join().unwrap()
    })
}

fn check(runtime: &Runtime) {
    free_pending_handles();
    let object = watched(runtime);
    let second = object.clone();
    // A copy dropped while another lives gives nothing up.
    drop(second);
    assert_eq!(free_pending_handles(), 0);
    // The last one goes on a thread the runtime has never seen. The drop
    // makes no call: the handle still holds the object.
    std::thread::spawn(move || drop(object)).join().unwrap();
    collect(runtime);
    assert!(watched_is_alive(runtime));
    assert_eq!(free_pending_handles(), 1);
    collect(runtime);
    assert!(!watched_is_alive(runtime));

    // With a queue, the main thread frees what was dropped.
    free_handles_on(&QUEUE);
    QUEUE.mark_pump_installed();
    let object = watched(runtime);
    std::thread::spawn(move || drop(object)).join().unwrap();
    assert!(watched_is_alive(runtime));
    QUEUE.pump();
    collect(runtime);
    assert!(!watched_is_alive(runtime));
    assert_eq!(free_pending_handles(), 0);
}

/// One test for both runtimes, as there is one queue per process.
#[test]
fn a_shared_handle_is_freed_after_its_last_owner_and_not_by_it() {
    #[cfg(all(feature = "coreclr", target_arch = "x86_64"))]
    if hao_runtime::find_dotnet_root().is_none() {
        eprintln!("skipping CoreCLR: .NET is not installed");
    } else {
        let runtime = Runtime::coreclr().unwrap();
        load(&runtime, Target::CoreClr);
        a_marked_thread_can_call_once_the_helpers_are_compiled(&runtime);
        check(&runtime);
        QUEUE.pump();
    }
    #[cfg(feature = "mono")]
    match Runtime::mono(&hao_runtime::MonoOptions::default()) {
        Ok(runtime) => {
            load(&runtime, Target::Mono);
            assert!(runtime.can_call_here());
            let object = watched(&runtime);
            assert!(watched_is_alive(&runtime));
            drop(object);
            free_pending_handles();
            QUEUE.pump();
            collect(&runtime);
            assert!(!watched_is_alive(&runtime));
        }
        Err(error) => eprintln!("skipping Mono: {error}"),
    }
}

#[cfg(all(feature = "coreclr", target_arch = "x86_64"))]
fn a_marked_thread_can_call_once_the_helpers_are_compiled(runtime: &Runtime) {
    use hao_runtime::gc_mode::CooperativeScope;

    assert!(runtime.can_call_here());
    drop(SharedObjectHandle::from(text(runtime)));
    {
        // SAFETY: only the answer depends on the mark: nothing is called.
        let _mode = unsafe { CooperativeScope::enter() };
        assert!(!runtime.can_call_here());
        // Left where it is, for a thread that can free it.
        assert_eq!(free_pending_handles(), 0);
    }
    runtime.warm_try_call().unwrap();
    {
        // SAFETY: as above.
        let _mode = unsafe { CooperativeScope::enter() };
        assert!(runtime.can_call_here());
    }
    assert_eq!(free_pending_handles(), 1);
}
