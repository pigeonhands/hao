//! `Godot.RenderingServer` — GPU readback and texture queries.

use std::ffi::c_void;

use hao_runtime::{Result, Runtime};

use super::GodotType;

/// `Godot.RenderingServer`'s bound methods, with signatures from GodotSharp's
/// metadata (see [`GodotType`](super::GodotType)).
#[allow(clippy::enum_variant_names)]
#[derive(hao::MethodRegistry)]
#[registry(on = GodotType::RenderingServer)]
enum RenderingServerMethod {
    #[sig(static "Texture2DGet" ({ GodotType::Rid }) -> { GodotType::Image })]
    Texture2dGet,
}

crate::bindings! {
    TEXTURE_2D_GET: RenderingServerMethod::Texture2dGet;
}

/// Resolve this module's bindings now, so later calls don't do the lookup
/// (which must not run on the game thread).
pub fn resolve_all(rt: &Runtime) -> Result<()> {
    TEXTURE_2D_GET.resolve(rt)?;
    Ok(())
}

/// GPU readback: returns a managed `Image` from the texture's RID.
///
/// `Texture2DGet` is a static method that internally fetches the
/// RenderingServer singleton pointer, so only the RID is passed.
pub fn texture_2d_get(rt: &Runtime, rid: u64) -> Result<*const c_void> {
    TEXTURE_2D_GET.call_ptr(rt, &[rid])
}
