//! Starts a game's Il2Cpp runtime (without Unity) to check that the key
//! names are the game's.
//! Set `HAO_IL2CPP_GAME` to the game folder. Skipped otherwise.

#![cfg(target_os = "linux")]

use hao_il2cpp_unity::{runtime::Il2Cpp, KeyCode};

#[test]
fn the_key_names_are_the_games() {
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

    let keys = il2cpp
        .class("UnityEngine.CoreModule", "UnityEngine", "KeyCode")
        .or_else(|_| il2cpp.class("UnityEngine.InputLegacyModule", "UnityEngine", "KeyCode"))
        .unwrap();
    let mut known = 0;
    for key in keys.fields().filter(|field| field.is_static()) {
        if let Some(found) = KeyCode::from_name(key.name()) {
            // SAFETY: a constant of an enum of `int`s.
            let value: i32 = unsafe { key.read_static() };
            assert_eq!(found, KeyCode(value), "{}", key.name());
            known += 1;
        }
    }
    assert!(known > 100, "{known} keys");
}
