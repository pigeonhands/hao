//! A minimal Mono (Unity) mod surface built on hao-mono-unity's typed wrappers.
//!
//! Unlike `hao-godot`'s examples, hao-mono-unity does **not** inject itself: the
//! host (e.g. `xur-stub`) captures the running Mono runtime and hands it over
//! with [`init`]. After that these helpers manipulate objects by address with
//! no raw offsets and no `write_u32` — the typed wrappers place the arguments in
//! the right registers and decode strings with the backend-correct layout.
//!
//! ```sh
//! cargo build --release -p hao-mono-unity --example transform_mod
//! ```

use hao_mono_unity::unity::{Image, Sprite, Transform, UnityObject};
use hao_mono_unity::{runtime, set_runtime, Runtime, Vector3};

/// Hand the captured Mono runtime to the mod. Call once from the injector,
/// after it has attached to the game's Mono domain.
pub fn init(rt: Runtime) {
    set_runtime(rt);
}

/// Teleport a `Transform` to a world-space point.
pub fn teleport(transform: usize, x: f32, y: f32, z: f32) -> hao_runtime::Result<()> {
    Transform::from_addr(transform).set_position(runtime()?, Vector3::new(x, y, z))
}

/// Scale a `Transform` uniformly (e.g. a chunky-player cheat).
pub fn set_uniform_scale(transform: usize, scale: f32) -> hao_runtime::Result<()> {
    Transform::from_addr(transform).set_local_scale(runtime()?, Vector3::new(scale, scale, scale))
}

/// Read the current world-space position back out.
pub fn position(transform: usize) -> hao_runtime::Result<Vector3> {
    Transform::from_addr(transform).position(runtime()?)
}

/// Read any `UnityEngine.Object`'s `name` (a `GameObject`, a `Component`, …).
pub fn object_name(object: usize) -> hao_runtime::Result<Option<String>> {
    UnityObject::from_addr(object).name(runtime()?)
}

/// Read a `Sprite`'s pixels as top-down RGBA8, e.g. an item icon to show in an
/// overlay. Works for GPU-only (non-readable) textures too, by reading them back
/// through a render texture. Call it from the game's main thread (a hook on a
/// per-frame game method), not from an overlay's render callback.
pub fn sprite_rgba(sprite: usize) -> hao_runtime::Result<Image> {
    Sprite::from_addr(sprite).read_rgba(runtime()?)
}
