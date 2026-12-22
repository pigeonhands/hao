//! A minimal Mono (Unity) mod surface built on hao-mono-unity's typed wrappers.
//!
//! hao-mono-unity does **not** inject itself: the host (e.g. `xur-stub`)
//! captures the running Mono runtime and hands it over with [`init`]. After
//! that these helpers manipulate objects by address with no raw offsets and no
//! `write_u32` — the typed wrappers place the arguments in the right registers
//! and copy strings out.
//!
//! Each helper takes an object address from the host, so each is `unsafe`: the
//! host vouches that the address is a live object of the named type.
//!
//! ```sh
//! cargo build --release -p hao-mono-unity --example transform_mod
//! ```

use hao_mono_unity::unity::{Image, Sprite, Transform, UnityObject};
use hao_mono_unity::{runtime, set_runtime, Runtime, Vector3};

/// Hand the captured Mono runtime to the mod. Call once from the injector,
/// after it has attached to the game's Mono domain; a second runtime is
/// ignored.
pub fn init(attached: Runtime) {
    let _ = set_runtime(attached);
}

/// Teleport a `Transform` to a world-space point.
///
/// # Safety
/// `transform` is the address of a live `UnityEngine.Transform`.
pub unsafe fn teleport(transform: usize, x: f32, y: f32, z: f32) -> hao_runtime::Result<()> {
    unsafe { Transform::from_addr(transform) }.set_position(runtime()?, Vector3::new(x, y, z))
}

/// Scale a `Transform` uniformly (e.g. a chunky-player cheat).
///
/// # Safety
/// `transform` is the address of a live `UnityEngine.Transform`.
pub unsafe fn set_uniform_scale(transform: usize, scale: f32) -> hao_runtime::Result<()> {
    unsafe { Transform::from_addr(transform) }
        .set_local_scale(runtime()?, Vector3::new(scale, scale, scale))
}

/// Read the current world-space position back out.
///
/// # Safety
/// `transform` is the address of a live `UnityEngine.Transform`.
pub unsafe fn position(transform: usize) -> hao_runtime::Result<Vector3> {
    unsafe { Transform::from_addr(transform) }.position(runtime()?)
}

/// Read any `UnityEngine.Object`'s `name` (a `GameObject`, a `Component`, …).
///
/// # Safety
/// `object` is the address of a live `UnityEngine.Object`.
pub unsafe fn object_name(object: usize) -> hao_runtime::Result<Option<String>> {
    unsafe { UnityObject::from_addr(object) }.name(runtime()?)
}

/// Read a `Sprite`'s pixels as top-down RGBA8, e.g. an item icon to show in an
/// overlay. Works for GPU-only (non-readable) textures too, by reading them back
/// through a render texture. Call it from the game's main thread (a hook on a
/// per-frame game method), not from an overlay's render callback.
///
/// # Safety
/// `sprite` is the address of a live `UnityEngine.Sprite`.
pub unsafe fn sprite_rgba(sprite: usize) -> hao_runtime::Result<Image> {
    unsafe { Sprite::from_addr(sprite) }.read_rgba(runtime()?)
}
