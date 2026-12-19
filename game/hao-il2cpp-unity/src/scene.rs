//! Scenes, and running code when one loads.

use std::{
    ffi::c_void,
    sync::{Arc, Mutex},
};

use hao_il2cpp_runtime::{Il2CppString, Il2CppValue, Original, Result, TypeInfo};

use crate::{binding::unity_class, values::LoadSceneMode};

/// `UnityEngine.SceneManagement.Scene`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct Scene {
    /// Unity's handle for the loaded scene; equal handles are the same scene.
    pub handle: i32,
}

unsafe impl Il2CppValue for Scene {
    fn matches(ty: TypeInfo) -> bool {
        ty.is_value_type("UnityEngine.SceneManagement", "Scene")
    }
}

unity_class! {
    Scene => "UnityEngine.CoreModule" "UnityEngine.SceneManagement" "Scene"; check scene_bindings_check;
    // An instance method of a struct takes a pointer to the struct as `this`.
    pub(crate) static fn get_name(scene: *mut c_void) -> Il2CppString = "get_name";
}
unity_class! {
    Scene => "UnityEngine.CoreModule" "UnityEngine.SceneManagement" "SceneManager"; check scene_manager_bindings_check;
    pub(crate) static fn get_active_scene() -> Scene = "GetActiveScene";
    // Unity calls this to raise `SceneManager.sceneLoaded`.
    pub(crate) hook fn scene_loaded(Scene, LoadSceneMode) -> () = "Internal_SceneLoaded";
}

impl Scene {
    /// The scene being played.
    pub fn active() -> Result<Self> {
        Scene::get_active_scene()
    }

    /// The scene's name, as listed in the game's build settings.
    pub fn name(&self) -> Result<String> {
        // Instance methods of structs take a pointer to the struct.
        let mut scene = *self;
        let name = Scene::get_name(&mut scene as *mut Scene as *mut c_void)?;
        Ok(name.to_rust().unwrap_or_default())
    }
}

type Callback = Arc<dyn Fn(Scene, LoadSceneMode) + Send + Sync>;

static CALLBACKS: Mutex<Vec<Callback>> = Mutex::new(Vec::new());
static HOOKED: Mutex<bool> = Mutex::new(false);

/// Runs `callback` on Unity's main thread after each scene loads, which is a
/// good time to add objects to the game. Panics are caught and printed.
pub fn on_scene_loaded(
    callback: impl Fn(Scene, LoadSceneMode) + Send + Sync + 'static,
) -> Result<()> {
    CALLBACKS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(Arc::new(callback));
    let mut hooked = HOOKED.lock().unwrap_or_else(|e| e.into_inner());
    if !*hooked {
        Scene::scene_loaded()?.hook(
            |scene: Scene, mode: LoadSceneMode, original: Original<_, ()>| {
                original.call((scene, mode));
                tracing::debug!(scene = scene.handle, mode = mode.0, "scene loaded");
                let callbacks = CALLBACKS.lock().unwrap_or_else(|e| e.into_inner()).clone();
                // Managed exceptions must flow back to Unity, not be caught here
                // (Rust can't catch foreign exceptions; catching would abort).
                for callback in callbacks {
                    callback(scene, mode);
                }
            },
        )?;
        *hooked = true;
        tracing::debug!("watching for scene loads");
    }
    Ok(())
}

/// Resolves every scene binding, for [`check_bindings`](crate::check_bindings).
pub(crate) fn check(out: &mut Vec<(String, hao_il2cpp_runtime::Error)>) {
    scene_bindings_check(out);
    scene_manager_bindings_check(out);
}
