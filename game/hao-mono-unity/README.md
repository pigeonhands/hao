# hao-mono-unity

[![crates.io](https://img.shields.io/crates/v/hao-mono-unity.svg)](https://crates.io/crates/hao-mono-unity) [![docs.rs](https://img.shields.io/docsrs/hao-mono-unity)](https://docs.rs/hao-mono-unity) [![license](https://img.shields.io/crates/l/hao-mono-unity.svg)](https://github.com/pigeonhands/hao)

Typed bindings to a Mono (Unity) game's runtime, for native mods built on
[`hao-runtime`](../../runtime/hao-runtime). This is the Mono counterpart to
[`hao-godot`](../hao-godot): the method-binding machinery (`Binding` and its
typed call surface) lives in `hao-runtime` and works for both CoreCLR and Mono,
so this crate adds only the Unity-specific parts.

Unlike `hao-godot`, this crate does **not** inject itself. The host (for example
[`xur-stub`](https://github.com/pigeonhands/xur)) captures the running Mono
runtime and hands it over with [`set_runtime`]; the wrappers then take objects by
address and need no raw offsets or `write_u32`.

- `unity`: `#[repr(transparent)]` newtypes over managed object addresses whose
  methods call `UnityEngine` methods resolved lazily on first use —
  - `GameObject` (`transform`, `set_active`, `active_self`), `Transform`
    (`position`/`set_position`, `local_scale`/`set_local_scale`, `parent`),
    `Component` (`transform`, `game_object`), and `UnityObject` (`name`, `destroy`)
  - textures: `Texture`, `Texture2D`, `RenderTexture` and `Sprite`, with CPU
    readback (`Image`, `Graphics`, `crop_top_down`/`flip_rows`) for pulling a
    game's usually GPU-only images back to the CPU
  - the declaring types come from the [`UnityType`] registry rather than raw
    strings
- `field`: [`FieldOf<T>`] names an instance field by its declaring type and field
  name, resolves its byte offset once (`Runtime::field_offset`, Mono's
  `mono_field_get_offset`) and caches it; [`FieldOf::bind`] then gives a typed
  `Field<T>` over the object
- value types `Vector2`, `Vector2I` and `Vector3`, re-exported from `hao-runtime`

There is no build-time dependency on any Unity assembly: every method and field is
resolved at runtime once the game is running and [`set_runtime`] has been called,
and each method is resolved by name and parameter count (so a missing or changed
overload is an error, not a crash).

```rust
use hao_mono_unity::unity::Transform;
use hao_mono_unity::{runtime, set_runtime, Runtime, Vector3};

/// Call once from the injector, after it has attached to the game's Mono domain.
pub fn init(rt: Runtime) {
    set_runtime(rt);
}

/// Teleport a `Transform` (by managed-object address) to a world-space point.
pub fn teleport(transform: usize, x: f32, y: f32, z: f32) -> hao_runtime::Result<()> {
    Transform::from_addr(transform).set_position(runtime()?, Vector3::new(x, y, z))
}
```

The Unity runtime may only be used from its main thread; call the wrappers from a
hook of a method the game runs there.

## Example

[`transform_mod`](examples/transform_mod.rs) is a minimal mod surface — teleport,
scale, rename and read a sprite — driven by a host that captures the runtime:

```sh
cargo build --release -p hao-mono-unity --example transform_mod
```

## Features

| Feature | |
| --- | --- |
| `reflect` | facet reflection roots, as in [hao](../../core/hao#reflection) |

## Logging

Lookups, JIT compilation and errors go through
[`tracing`](https://crates.io/crates/tracing); nothing is printed unless the mod
installs a subscriber (e.g. `tracing-subscriber`). `RUST_LOG=hao_runtime=debug`
then shows what the runtime is doing.

## Documentation

The API docs are on [docs.rs](https://docs.rs/hao-mono-unity).
