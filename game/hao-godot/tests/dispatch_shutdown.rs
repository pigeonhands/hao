#![cfg(target_arch = "x86_64")]

//! Shutting the lifecycle down while another thread waits in
//! `dispatch::call`. Its own test binary: the pump and the queue are
//! process-global.

use std::{sync::mpsc, time::Duration};

use hao_godot::{dispatch, lifecycle};

/// Stands in for a JIT-compiled per-frame method: long enough to hook.
#[inline(never)]
extern "C" fn fake_frame(a: usize, b: usize, c: usize, d: usize, e: usize) -> usize {
    let mut acc = std::hint::black_box(a);
    for value in [b, c, d, e] {
        acc = acc.wrapping_mul(31).rotate_left(7) ^ std::hint::black_box(value);
    }
    acc
}

#[test]
fn a_waiting_call_returns_once_the_lifecycle_is_shut_down() {
    lifecycle::start_pump(fake_frame as *const () as usize).unwrap();
    // One frame, so this thread is the main thread.
    fake_frame(1, 2, 3, 4, 5);

    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = sender.send(dispatch::call(|| 7));
    });
    // No further frame runs: the call is still waiting when the shutdown comes.
    std::thread::sleep(Duration::from_millis(200));
    std::thread::spawn(lifecycle::shutdown).join().unwrap();

    let called = receiver
        .recv_timeout(Duration::from_secs(10))
        .expect("the call is still waiting after the shutdown");
    assert!(called.is_err(), "the closure was dropped, not run");
    assert!(
        dispatch::queue(|| ()).is_err(),
        "nothing is accepted any more"
    );
    assert!(dispatch::call(|| 7).is_err(), "on the main thread too");
}
