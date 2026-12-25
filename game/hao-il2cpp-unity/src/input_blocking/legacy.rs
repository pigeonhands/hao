//! Hooks on the game's reads of `UnityEngine.Input`, and of the queue of key
//! events text fields take their text from.

use hao_il2cpp_runtime::{Class, Il2CppString, Method, Object, Original, Result};

use super::{filter::mouse_button, is_down, is_filtering, with_filter};
use crate::{key_names::readable_keys, values::EventType, KeyCode, Vector2, Vector3};

/// Hooks what the game has of the reads; a build leaves out those nothing in
/// it uses.
pub(super) fn install() {
    let mut hooked = 0;
    match input_class() {
        Ok(input) => hooked += input.methods().filter(hook_read).count(),
        Err(e) => tracing::warn!("the game's input can't be kept from it: {e}"),
    }
    match hook_event_queue() {
        Ok(()) => hooked += 1,
        Err(e) => tracing::debug!("not watching the queue of key events: {e}"),
    }
    tracing::debug!(hooked, "keeping the UI's input from the game");
}

fn input_class() -> Result<Class> {
    crate::il2cpp()?.class("UnityEngine.InputLegacyModule", "UnityEngine", "Input")
}

/// Hooks `method` if it is a read of the keyboard or mouse.
///
/// Some of these call another (`GetKey` calls `GetKeyInt`). Both are hooked, as
/// compiled code may have the call inlined; asking the filter twice gives the
/// same answer.
fn hook_read(method: &Method) -> bool {
    let hooked = match method.name() {
        "GetKey" | "GetKeyDown" | "GetKeyUp" | "GetKeyInt" | "GetKeyDownInt" | "GetKeyUpInt" => {
            if method.check_types::<(KeyCode,), bool>().is_ok() {
                method.hook(|key: KeyCode, original: Original<_, bool>| {
                    original.call((key,)) && shows(|filter| filter.shows_key(key))
                })
            } else {
                method.hook(named_button)
            }
        }
        "GetKeyString" | "GetKeyDownString" | "GetKeyUpString" | "GetButton" | "GetButtonDown"
        | "GetButtonUp" => method.hook(named_button),
        "GetMouseButton" | "GetMouseButtonDown" | "GetMouseButtonUp" => {
            method.hook(|button: i32, original: Original<_, bool>| {
                original.call((button,)) && shows(|filter| filter.shows_key(mouse_button(button)))
            })
        }
        "get_anyKey" => method.hook(|original: Original<_, bool>| {
            original.call(()) && shows(|filter| filter.shows_any_key(readable_keys(), is_down))
        }),
        "get_anyKeyDown" => method.hook(|original: Original<_, bool>| {
            original.call(()) && shows(|filter| filter.shows_any_press(readable_keys(), is_down))
        }),
        "GetAxis" => method.hook(|name: Il2CppString, original: Original<_, f32>| {
            axis(name, true, original.call((name,)))
        }),
        "GetAxisRaw" => method.hook(|name: Il2CppString, original: Original<_, f32>| {
            axis(name, false, original.call((name,)))
        }),
        "get_mouseScrollDelta" => method.hook(|original: Original<_, Vector2>| {
            let scroll = original.call(());
            if shows(|filter| !filter.wanted().pointer) {
                scroll
            } else {
                Vector2::default()
            }
        }),
        "get_mousePositionDelta" => method.hook(|original: Original<_, Vector3>| {
            let movement = original.call(());
            if shows(|filter| filter.shows_mouse_movement()) {
                movement
            } else {
                Vector3::default()
            }
        }),
        "get_inputString" => method.hook(|original: Original<_, Il2CppString>| {
            let typed = original.call(());
            if shows(|filter| !filter.wanted().keyboard) {
                return typed;
            }
            crate::il2cpp()
                .and_then(|il2cpp| Il2CppString::new(il2cpp, ""))
                .unwrap_or(typed)
        }),
        _ => return false,
    };
    if let Err(e) = &hooked {
        tracing::debug!(method = %method.signature(), "not hooked: {e}");
    }
    hooked.is_ok()
}

/// Whether the filter lets the game see the input being read.
fn shows(ask: impl FnOnce(&mut super::Filter) -> bool) -> bool {
    !is_filtering() || with_filter(ask)
}

/// A virtual button, or a key by its name.
fn named_button(name: Il2CppString, original: Original<(Il2CppString,), bool>) -> bool {
    original.call((name,))
        && shows(|filter| {
            let name = name.to_rust().unwrap_or_default();
            filter.shows_named_button(&name, readable_keys(), is_down)
        })
}

fn axis(name: Il2CppString, smoothed: bool, value: f32) -> f32 {
    let shown = shows(|filter| {
        let name = name.to_rust().unwrap_or_default();
        filter.shows_axis(&name, smoothed, value, readable_keys(), is_down)
    });
    if shown {
        value
    } else {
        0.0
    }
}

/// Hooks `Event.PopEvent`, which the game's text fields take keys from, to
/// drop the ones typed into the UI. Left in the queue, they would be typed
/// into the game's field later.
fn hook_event_queue() -> Result<()> {
    let event = crate::il2cpp()?.class("UnityEngine.IMGUIModule", "UnityEngine", "Event")?;
    let event_type = event.method("get_rawType", 0)?;
    event_type.check_types::<(Object,), EventType>()?;
    event_type.code()?;
    event
        .method("PopEvent", 1)?
        .hook(move |event: Object, original: Original<_, bool>| loop {
            if !original.call((event,)) {
                return false;
            }
            if shows(|filter| !filter.wanted().keyboard) {
                return true;
            }
            // SAFETY: the types were checked above, and the method has code.
            let kind: EventType = unsafe { event_type.call_unchecked((event,)) };
            if kind != EventType::KEY_DOWN {
                return true;
            }
        })?;
    Ok(())
}
