//! A mod's `on_init` callback runs on the thread that starts the runtime,
//! which is Unity's main thread, before any frame. Starts a game's Il2Cpp
//! runtime (without Unity) to check `dispatch::call` made there runs inline.
//! Set `HAO_IL2CPP_GAME` to the game folder. Skipped otherwise.

#![cfg(target_os = "linux")]

use std::sync::{
    atomic::{AtomicBool, AtomicI32, Ordering},
    Arc,
};

use hao_il2cpp_unity::{dispatch, runtime::Il2Cpp};

#[test]
fn a_call_from_on_init_runs_inline() {
    let Some(game) = std::env::var_os("HAO_IL2CPP_GAME").map(std::path::PathBuf::from) else {
        eprintln!("skipping: set HAO_IL2CPP_GAME to an Il2Cpp game folder");
        return;
    };
    let data_dir = std::fs::read_dir(&game)
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.path().join("il2cpp_data")))
        .find(|p| p.join("Metadata/global-metadata.dat").exists())
        .unwrap();

    // The call would otherwise wait for a frame that this thread, the only
    // one that could run it, never gets to.
    let finished = Arc::new(AtomicBool::new(false));
    let watched = finished.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(20));
        if !watched.load(Ordering::SeqCst) {
            eprintln!("dispatch::call from on_init is still waiting");
            std::process::exit(2);
        }
    });

    static CALLED: AtomicI32 = AtomicI32::new(0);
    static WAS_MAIN_THREAD: AtomicBool = AtomicBool::new(false);
    hao_il2cpp_unity::on_init(|_| {
        WAS_MAIN_THREAD.store(dispatch::is_main_thread(), Ordering::SeqCst);
        CALLED.store(dispatch::call(|| 42)?, Ordering::SeqCst);
        Ok(())
    });

    let il2cpp =
        Il2Cpp::load(hao_il2cpp_unity::runtime::find_game_assembly(&game).unwrap()).unwrap();
    il2cpp.init_standalone(&data_dir).unwrap();
    finished.store(true, Ordering::SeqCst);

    assert!(WAS_MAIN_THREAD.load(Ordering::SeqCst));
    assert_eq!(CALLED.load(Ordering::SeqCst), 42);

    // Another thread's call waits for a frame. None comes before the
    // shutdown, which ends the wait: made on the main thread, it runs what
    // is still queued.
    let waiting = std::thread::spawn(|| dispatch::call(|| 1));
    while !dispatch_has_work() {
        std::thread::yield_now();
    }
    hao_il2cpp_unity::shutdown();
    assert_eq!(waiting.join().unwrap().unwrap(), 1);
    let refused = dispatch::queue(|| {});
    assert!(
        matches!(refused, Err(hao_il2cpp_unity::runtime::Error::Dispatch(_))),
        "{refused:?}"
    );
    assert!(dispatch::call(|| 1).is_err());
}

/// Whether a closure is queued, seen through the waker.
fn dispatch_has_work() -> bool {
    static QUEUED: AtomicBool = AtomicBool::new(false);
    static WAKER_SET: AtomicBool = AtomicBool::new(false);
    if !WAKER_SET.swap(true, Ordering::SeqCst) {
        dispatch::set_waker(|| QUEUED.store(true, Ordering::SeqCst));
    }
    QUEUED.load(Ordering::SeqCst)
}
