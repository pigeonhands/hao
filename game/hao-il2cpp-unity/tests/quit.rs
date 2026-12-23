//! Starts a game's Il2Cpp runtime (without Unity) to check that `on_quit`
//! callbacks run when the game quits.
//! Set `HAO_IL2CPP_GAME` to the game folder. Skipped otherwise.

#![cfg(target_os = "linux")]

use std::sync::Mutex;

use hao_il2cpp_unity::{application, on_quit, runtime::Il2Cpp};

#[test]
fn callbacks_run_when_the_game_quits() {
    let Some(game) = std::env::var_os("HAO_IL2CPP_GAME").map(std::path::PathBuf::from) else {
        eprintln!("skipping: set HAO_IL2CPP_GAME to an Il2Cpp game folder");
        return;
    };
    let data_dir = std::fs::read_dir(&game)
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.path().join("il2cpp_data")))
        .find(|p| p.join("Metadata/global-metadata.dat").exists())
        .unwrap();
    let il2cpp =
        Il2Cpp::load(hao_il2cpp_unity::runtime::find_game_assembly(&game).unwrap()).unwrap();
    il2cpp.init_standalone(&data_dir).unwrap();

    // `Quit(int)` is Unity's own, which isn't here: nothing past the hook
    // is to run.
    let application = il2cpp
        .class("UnityEngine.CoreModule", "UnityEngine", "Application")
        .unwrap();
    let engine = application.method("Quit", 1).unwrap().hook_void_block();
    engine.unwrap().set_blocked(true);

    static EXIT_CODES: Mutex<Vec<i32>> = Mutex::new(Vec::new());
    on_quit(|exit_code| {
        EXIT_CODES.lock().unwrap().push(exit_code);
        hao_il2cpp_unity::shutdown();
    })
    .unwrap();
    on_quit(|exit_code| EXIT_CODES.lock().unwrap().push(-exit_code)).unwrap();
    application::quit(3).unwrap();
    assert_eq!(*EXIT_CODES.lock().unwrap(), [3, -3]);
    assert!(hao_il2cpp_unity::is_shutting_down());
}
