# hao-godot

[![crates.io](https://img.shields.io/crates/v/hao-godot.svg)](https://crates.io/crates/hao-godot) [![docs.rs](https://img.shields.io/docsrs/hao-godot)](https://docs.rs/hao-godot) [![license](https://img.shields.io/crates/l/hao-godot.svg)](https://github.com/pigeonhands/hao)

Attach to a Godot (or any CoreCLR / .NET) game from a native mod and call into its managed code.

A mod is a `cdylib` loaded before the game starts its runtime (on Linux with `LD_PRELOAD`). Unlike
Mono, CoreCLR has no "attach to the running runtime" API, so hao captures the host as the game
creates it — hooking the loader to see `libcoreclr` arrive, then `coreclr_initialize` to read its
handle. `on_clr_init` hands you that [`ClrHost`](https://docs.rs/hao-runtime/latest/hao_runtime/attach/struct.ClrHost.html), and `host.attach_detected()` builds a
[`hao_runtime::Runtime`](https://docs.rs/hao-runtime) bound to the game's CLR, whichever .NET
version that is.

```rust
#[used]
#[link_section = ".init_array"]
static LOAD: extern "C" fn() = load;

extern "C" fn load() {
    hao_godot::init_logging();
    // Before the CLR loads GodotSharp: has the method Godot calls every frame call the mod.
    hao_godot::lifecycle::hook_frame_callback("libmymod.so");
    hao_godot::on_clr_init(|host| {
        // Attach to the game's CLR and keep the runtime for the rest of the mod.
        let runtime = host.attach_detected().unwrap();
        let _ = hao_godot::set_runtime(runtime.clone());
        // Hooks the compiled method instead if GodotSharp was already loaded.
        hao_godot::lifecycle::ensure_frame_pump(&runtime).unwrap();
        hao_godot::on_process(|| {
            // Every frame, on Godot's main thread, where the engine's API may be called.
            let runtime = hao_godot::runtime().unwrap();
            if let Ok(frames) = hao_godot::engine::engine::get_process_frames(runtime) {
                if frames % 600 == 0 {
                    tracing::info!("{frames} frames, {:?}", scene_children());
                }
            }
        });
    });
}

/// The names of the nodes right below the loaded scene's root.
fn scene_children() -> hao_runtime::Result<Vec<String>> {
    let Some(scene) = hao_godot::SceneTree::current()?.current_scene()? else {
        return Ok(Vec::new());
    };
    scene.children()?.iter().map(|node| node.name()).collect()
}
```

- the attach machinery lives in [`hao_runtime::attach`](https://docs.rs/hao-runtime) and is
  re-exported here, as are the stored runtime (`set_runtime` / `runtime`); `init_logging` is a
  one-call `tracing` setup (console + stderr) for an injected mod
- the `on_clr_init` callback runs on a background thread, not the game's init thread — managed
  work during `coreclr_initialize` corrupts the runtime's bootstrap
- the engine's API belongs to Godot's main thread: `lifecycle` runs callbacks there every frame,
  and `dispatch::queue` / `dispatch::call` carry a closure there from any other thread (a `call`
  made on the main thread runs inline, and none is left waiting by `lifecycle::shutdown`);
  `lifecycle::wait_for_first_frame` tells whether the frames arrive
- `SceneTree` and `Node` hold game objects by GC handle: walk the tree, keep a node between frames,
  and get an error, not a crash, from one Godot has freed
- `Texture2D::read_rgba` gives a texture's pixels, atlas regions included:

  ```rust
  use hao_godot::{Texture2D, TextureRgba};
  use hao_runtime::{ObjectHandle, SharedObjectHandle};

  /// The size of `icon` and the red, green, blue and alpha of its top left pixel.
  ///
  /// # Safety
  /// `icon` holds a `Godot.Texture2D`.
  unsafe fn top_left(icon: ObjectHandle) -> hao_runtime::Result<(u32, u32, [u8; 4])> {
      // SAFETY: the caller's promise.
      let icon = unsafe { Texture2D::from_handle(SharedObjectHandle::from(icon)) };
      let TextureRgba { width, height, pixels } = icon.read_rgba()?;
      Ok((width, height, [pixels[0], pixels[1], pixels[2], pixels[3]]))
  }
  ```
- `dispatch::main_thread_queue` gives the queue itself; its `on_stall` reports a queue that no
  frame empties
- `engine` is the layer below, with a function per GodotSharp method on object addresses; more methods
  are bound with `hao_runtime::bindings!`, or with typed bindings generated for the game's own
  assemblies by
  [`hao-runtime-macros`](../../runtime/hao-runtime-macros)
- CoreCLR's collector moves objects, so the wrappers copy strings and pixels out while the call
  that produced them is still on the stack; an object kept between frames goes in a
  `hao_runtime::ObjectHandle`

## Examples

Build one, then add `LD_PRELOAD=/path/to/target/release/examples/lib<name>.so %command%` to the
game's Steam launch options and run it from a terminal to see the logs.

```sh
cargo build --release -p hao-godot --example capture
```

- [`capture`](examples/capture.rs): captures the game's running CoreCLR host and logs it — the
  proof the attach works.
- [`call`](examples/call.rs): attaches hao's runtime and calls a managed method
  (`Environment.ProcessId`) to prove the whole call path works.
- [`godot_types`](examples/godot_types.rs): calls the game's own GodotSharp API (`OS.GetName`, …)
  through bindings generated from its `GodotSharp.dll`.
- [`profiler`](examples/profiler.rs): registers hao-runtime's CoreCLR profiler, which observes JIT
  compilation and exposes JITed native code addresses — the basis for patching the game's methods.
- [`rewrite`](examples/rewrite.rs): rewrites the game assembly's IL before CoreCLR JITs it, so one
  of the game's own methods calls back into Rust, with no injected assembly.

## Documentation

The API docs are on [docs.rs](https://docs.rs/hao-godot/latest/hao_godot/):

| | |
| --- | --- |
| [`engine`](https://docs.rs/hao-godot/latest/hao_godot/engine/index.html) | typed bindings to GodotSharp engine types |
| [`objects`](https://docs.rs/hao-godot/latest/hao_godot/objects/index.html) | `SceneTree`, `Node` and `Texture2D`, types with methods |
| [`lifecycle`](https://docs.rs/hao-godot/latest/hao_godot/lifecycle/index.html) | per-frame callbacks on Godot's main thread |
| [`dispatch`](https://docs.rs/hao-godot/latest/hao_godot/dispatch/index.html) | run code on the main thread |
| [`binding`](https://docs.rs/hao-godot/latest/hao_godot/binding/index.html) | bind any GodotSharp method by name |

The `reflect` feature adds facet reflection roots, as in [hao](../../core/hao#reflection).

## Logging

Logs go through [`tracing`](https://crates.io/crates/tracing). `init_logging` installs a subscriber
writing to stderr (and allocates a console where one is needed); set the level with `RUST_LOG`,
e.g. `RUST_LOG=hao_godot=debug,hao_runtime=debug`. `init_logging` comes with the `logging` feature,
on by default; a mod with its own subscriber can turn default features off to drop
`tracing-subscriber`.
