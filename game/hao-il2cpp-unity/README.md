# hao-il2cpp-unity

[![crates.io](https://img.shields.io/crates/v/hao-il2cpp-unity.svg)](https://crates.io/crates/hao-il2cpp-unity) [![docs.rs](https://img.shields.io/docsrs/hao-il2cpp-unity)](https://docs.rs/hao-il2cpp-unity) [![license](https://img.shields.io/crates/l/hao-il2cpp-unity.svg)](https://github.com/pigeonhands/hao)

Typed Unity wrappers for mods of Unity Il2Cpp games, on top of
[`hao-il2cpp-runtime`](../hao-il2cpp-runtime).

The runtime crate finds and hooks methods by name and knows nothing about Unity. This crate wraps
common Unity functionality the same way for any Unity game:

- `GameObject` (create, find, add/get components, activate, tag, layer), `Transform` (position,
  rotation, scale, parent/children, find), `RectTransform`, `Canvas`, `Camera` and TextMeshPro
  text; `Component::is_enabled`/`set_enabled`
- value types `Vector2`, `Vector3` (with arithmetic, `dot`, `magnitude`, `normalized`, `distance`),
  `Quaternion` (`Quaternion::euler`), `Color` (named constants), and the `KeyCode` enum
- `TextOverlay`: a line of text drawn over the game in one call
- `find_objects_of_type::<T>()` / `find_object_of_type::<T>()` and `GameObject::get_component`
  / `Component::get_component` query live objects by type (`Object.FindObjectsOfType`,
  `GetComponent`)
- lifecycle: `on_scene_loaded` (a scene loads), `on_update` (each frame), `on_render` (on the
  render thread after each camera renders — where to draw an overlay), and `on_quit` (before
  `Application.Quit`, to end what the mod has running)
- `gl`: immediate-mode drawing (`GL.Begin`/`Vertex3`/`Color`/…) for use inside `on_render`
- `Camera::world_to_overlay`: where on the overlay to draw something that is at a position in the
  world
- `input` (keys and mouse; `KeyCode::from_name` finds a key by its name), `screen` (size), `time`,
  `application`, and `log`/`log_warning`/`log_error` (`Debug.Log`, to the game's `Player.log`)

### Drawing on top of the game

`on_render` runs your callback in Unity's render pipeline (it hooks
`Camera.FireOnPostRender`, which the engine calls from native code per camera render). From there
you can draw with the `gl` immediate-mode module.

A plain `gl` draw sits *under* the game's screen-space UI, which the engine composites after the
cameras. To draw on top of it, use an `OverlaySurface`: it renders your `gl` drawing into a
`RenderTexture` shown by a top-most screen-space-overlay canvas, following the screen size and
surviving scene loads. (`OverlayCanvas` is the bare top-most canvas, and `TextOverlay` a line of
text built on it.)

`Camera::world_to_overlay` says where on the overlay an object is, for a label or a marker on it:

```rust
use hao_il2cpp_unity::{runtime::Result, Camera, GameObject, Vector2};

/// Where to put a label on the object named `name`; `None` when it isn't in front of the camera.
fn label_point(name: &str) -> Result<Option<Vector2>> {
    let (Some(camera), Some(object)) = (Camera::main()?, GameObject::find(name)?) else {
        return Ok(None);
    };
    camera.world_to_overlay(object.transform()?.position()?)
}
```

For a full UI, enable the `egui` feature and call `egui::on_egui(|ctx| { … })`: it renders an
[egui](https://github.com/emilk/egui) interface onto an `OverlaySurface`, above the game's own UI
and taking mouse and keyboard input. Its triangles are emitted with `gl`, and font atlas changes are written a
block at a time, or as the whole atlas in a game built without `Texture2D.SetPixels`. See
`examples/egui_demo.rs`.

Input the UI wants is kept from the game: a click, drag or scroll on a window, and what is typed
while a widget has the keyboard. This covers games that read `UnityEngine.Input` (also through the
uGUI event system, or Rewired where it uses Unity's input) and the Input System package. Modifier
keys, gamepads, touches and the mouse position still reach the game, and so does what it reads from
the system by itself, such as Rewired's raw input on Windows. If it causes trouble in a game, turn
it off before `on_egui`, and none of the game's input is hooked:

```rust,no_run
#[cfg(feature = "egui")]
fn show_menu() -> hao_il2cpp_unity::runtime::Result<()> {
    use hao_il2cpp_unity::egui;

    egui::set_input_blocking(false);
    egui::on_egui(|ctx| {
        egui::Window::new("my mod").show(ctx, |ui| {
            ui.label("a click here is a click in the game too");
        });
    })
}
```

Each Unity method is looked up the first time it's used and checked against the game's real
signature, so a game built with a different Unity version gives an error instead of a crash.
`check_bindings` checks them all at once.

```rust
use std::sync::OnceLock;

use hao_il2cpp_unity::{on_scene_loaded, TextOverlay};

static OVERLAY: OnceLock<TextOverlay> = OnceLock::new();

#[used]
#[link_section = ".init_array"]
static LOAD: extern "C" fn() = load;

extern "C" fn load() {
    hao_il2cpp_unity::on_init(|_| {
        on_scene_loaded(|scene, _| {
            let overlay = OVERLAY.get_or_init(|| TextOverlay::new("my mod").unwrap());
            overlay.set_text(&format!("scene: {}", scene.name().unwrap())).unwrap();
        })
    });
}
```

Unity's API may only be used from its main thread, which hooks of methods the game calls there
(like `on_scene_loaded`'s callbacks) run on. Other threads hand work over with `dispatch::queue`
and `dispatch::call`; `dispatch::main_thread_queue` is the queue behind them, whose `on_stall`
reports that nothing empties it. `shutdown` ends every wait, and `on_quit` is where to call it:

```rust
use hao_il2cpp_unity::{input, on_quit, on_update, runtime::Result, shutdown, KeyCode};

/// Calls `toggle` when the key named `key` ("F2", as a config file has it) is pressed.
fn watch_key(key: &str, toggle: fn()) -> Result<()> {
    let key = KeyCode::from_name(key).unwrap_or(KeyCode::F2);
    on_update(move || {
        if input::key_down(key).unwrap_or(false) {
            toggle();
        }
    })?;
    on_quit(|_exit_code| shutdown())
}
```

## Examples

These are mods for Megabonk's Linux build. Build one, then add
`LD_PRELOAD=/path/to/target/release/examples/lib<name>.so %command%` to the game's Steam launch
options. The `egui_demo` and `megabonk` mods need the `egui` feature.

- [`scene_overlay`](examples/scene_overlay.rs): draws a live overlay over the game with the
  current scene, scenes loaded and a smoothed FPS, refreshed every frame via `on_update`. Works
  in most Unity games with TextMeshPro.
- [`render_overlay`](examples/render_overlay.rs): draws a crosshair and a panel over the game with
  `GL` immediate mode from the `on_render` hook (using a `Hidden/Internal-Colored` material),
  toggled with F1.
- [`egui_demo`](examples/egui_demo.rs): an [egui](https://github.com/emilk/egui) window over the
  game (a time-scale slider driven by the live `Time.timeScale`, a text field and a scroll area),
  toggled with F1 — the `egui` feature.
- [`heal_mod`](examples/heal_mod.rs): doubles healing by hooking the game's own
  `PlayerHealth.Heal`, reads the player's `hp` field and logs to `Player.log`.
- [`megabonk`](examples/megabonk.rs): an egui mod menu with godmode (skips `PlayerHealth.Damage`)
  and item spawning (calls `ItemInventory.AddItem`), capturing the live inventory from its
  per-frame `Tick` — the `egui` feature.

```sh
cargo build --release -p hao-il2cpp-unity --example scene_overlay
cargo build --release -p hao-il2cpp-unity --features egui --example megabonk
```

## Logging

Errors, debug and trace messages (the game binary being found, `il2cpp_init`, hooks being
installed and removed, lookups) go through [`tracing`](https://crates.io/crates/tracing). Nothing
is printed unless the mod installs a subscriber, e.g. with `tracing-subscriber`:

```rust
let filter = tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into());
let _ = tracing_subscriber::fmt().with_env_filter(filter).with_writer(std::io::stderr).try_init();
```

Then `RUST_LOG=hao_il2cpp_runtime=debug` in the game's launch options shows what hao is doing.

## Documentation

The API docs are on [docs.rs](https://docs.rs/hao-il2cpp-unity/latest/hao_il2cpp_unity/). The crate page lists the wrapped Unity
types; the modules are:

| | |
| --- | --- |
| [`time`](https://docs.rs/hao-il2cpp-unity/latest/hao_il2cpp_unity/time/index.html), [`screen`](https://docs.rs/hao-il2cpp-unity/latest/hao_il2cpp_unity/screen/index.html), [`input`](https://docs.rs/hao-il2cpp-unity/latest/hao_il2cpp_unity/input/index.html), [`application`](https://docs.rs/hao-il2cpp-unity/latest/hao_il2cpp_unity/application/index.html) | Unity's static classes |
| [`gl`](https://docs.rs/hao-il2cpp-unity/latest/hao_il2cpp_unity/gl/index.html) | immediate-mode drawing with `UnityEngine.GL` |
| [`mesh`](https://docs.rs/hao-il2cpp-unity/latest/hao_il2cpp_unity/mesh/index.html) | a `Mesh` built from slices and drawn with one call |
| [`egui`](https://docs.rs/hao-il2cpp-unity/latest/hao_il2cpp_unity/egui/index.html) | an egui overlay (the `egui` feature) |
| [`dispatch`](https://docs.rs/hao-il2cpp-unity/latest/hao_il2cpp_unity/dispatch/index.html) | run code on the main thread: `queue` it, or `call` and wait (inline when already there); `shutdown` ends every wait |

| Feature | |
| --- | --- |
| `egui` | the egui overlay |
| `reflect` | facet reflection roots, as in [hao](../../core/hao#reflection) |

## Tests

`HAO_IL2CPP_GAME=/path/to/game cargo test -p hao-il2cpp-unity` starts the game's Il2Cpp runtime
without Unity and checks every wrapped method exists with the expected signature, that
`dispatch::call` from an `on_init` callback runs inline, that `on_quit` callbacks run and the key
names are the game's, and (for Megabonk) that the `heal_mod`
example installs its hook. Without the variable those tests skip.
