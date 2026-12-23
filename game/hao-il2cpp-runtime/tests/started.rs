//! Asking for the runtime before and after the game has started it. The part
//! with a real runtime (without Unity) needs `HAO_IL2CPP_GAME` set to a game
//! folder, and is skipped otherwise.

#![cfg(target_os = "linux")]

use hao_il2cpp_runtime::{game_assembly_beside_executable, Error, Il2Cpp};

#[test]
fn the_runtime_is_given_once_it_has_started() {
    // No game binary in this process.
    assert!(matches!(Il2Cpp::started(), Err(Error::NotFound(_))));
    assert!(matches!(
        Il2Cpp::started_attached(),
        Err(Error::NotFound(_))
    ));

    let Some(game) = std::env::var_os("HAO_IL2CPP_GAME").map(std::path::PathBuf::from) else {
        eprintln!("skipping: set HAO_IL2CPP_GAME to an Il2Cpp game folder");
        return;
    };
    let data_dir = std::fs::read_dir(&game)
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.path().join("il2cpp_data")))
        .find(|p| p.join("Metadata/global-metadata.dat").exists())
        .unwrap();

    // Loaded but not started: a runtime that was touched here would abort
    // the process when it is started below.
    let il2cpp = Il2Cpp::load(hao_il2cpp_runtime::find_game_assembly(&game).unwrap()).unwrap();
    for _ in 0..2 {
        assert!(matches!(Il2Cpp::started(), Err(Error::NotStarted)));
        let on_a_thread = std::thread::spawn(|| Il2Cpp::started_attached().is_ok());
        assert!(!on_a_thread.join().unwrap());
    }

    il2cpp.init_standalone(&data_dir).unwrap();
    assert!(std::ptr::eq(Il2Cpp::started().unwrap(), il2cpp));
    std::thread::spawn(|| {
        let current = || unsafe {
            let il2cpp = Il2Cpp::started().unwrap();
            (il2cpp.api().il2cpp_thread_current)()
        };
        assert!(current().is_null());
        let il2cpp = Il2Cpp::started_attached().unwrap();
        let thread = current();
        assert!(!thread.is_null());
        assert_eq!(
            il2cpp.string("attached").unwrap().to_rust().unwrap(),
            "attached"
        );
        // A second time it is the same thread, and one that was detached in
        // between is attached again.
        Il2Cpp::started_attached().unwrap();
        assert_eq!(current(), thread);
        il2cpp.detach_thread();
        assert!(current().is_null());
        Il2Cpp::started_attached().unwrap();
        assert!(!current().is_null());
        il2cpp.detach_thread();
    })
    .join()
    .unwrap();
}

const CHILD: &str = "HAO_IL2CPP_BESIDE_EXECUTABLE_CHILD";

/// Run from another folder by the test below, as a game's executable.
#[test]
fn beside_executable_child() {
    if std::env::var_os(CHILD).is_some() {
        println!("found {:?}", game_assembly_beside_executable());
    }
}

#[test]
fn a_game_has_its_binary_beside_its_executable() {
    assert_eq!(game_assembly_beside_executable(), None);

    let folder = std::env::temp_dir().join(format!("hao-il2cpp-game-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let executable = folder.join("Game.x86_64");
    std::fs::copy(std::env::current_exe().unwrap(), &executable).unwrap();
    let game_binary = folder.join("GameAssembly.so");
    std::fs::write(&game_binary, b"\x7fELF").unwrap();
    let output = std::process::Command::new(&executable)
        .args(["--exact", "beside_executable_child", "--nocapture"])
        .env(CHILD, "1")
        .output()
        .unwrap();
    std::fs::remove_dir_all(&folder).unwrap();
    let output = String::from_utf8_lossy(&output.stdout);
    let expected = format!("found {:?}", Some(game_binary));
    assert!(output.contains(&expected), "{output}");
}
