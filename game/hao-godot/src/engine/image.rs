//! `Godot.Image` — format conversion, decompression, pixel data.

use hao_runtime::{Backend, Binding, Error, ObjectHandle, Result, Runtime};

use super::GodotType;

pub use super::texture_readback::{clear_atlas_cache, warm_texture_readback, TextureRgba};

crate::binding::binding_class! {
    ImageMethod on GodotType::Image;
    instance decompress = "Decompress" () -> { GodotType::Error };
    instance convert    = "Convert"    ({ GodotType::ImageFormat }) -> void;
    instance get_data   = "GetData"    () -> [u8];
    instance get_format = "GetFormat"  () -> { GodotType::ImageFormat };
    instance get_width  = "GetWidth"   () -> i32;
    instance get_height = "GetHeight"  () -> i32;
    instance is_empty   = "IsEmpty"    () -> bool;
}

/// Godot Image.Format enum values.
pub mod format {
    /// `FORMAT_RGBA8`: four 8-bit channels per pixel.
    pub const RGBA8: i64 = 5;
}

/// Godot's `Error` enum, as `Image.Decompress` returns it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GodotError(pub i32);

impl GodotError {
    /// `Error.Ok`: the call succeeded.
    pub const OK: GodotError = GodotError(0);

    /// Whether this is [`GodotError::OK`].
    pub fn is_ok(self) -> bool {
        self == Self::OK
    }
}

impl std::fmt::Display for GodotError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "godot error {}", self.0)
    }
}

/// Decompress a compressed (e.g. VRAM or BasisU) image in place. Fails with
/// Godot's error code, which an image that isn't compressed also gives.
pub fn decompress(rt: &Runtime, instance: usize) -> Result<()> {
    let error = GodotError(DECOMPRESS.call1(rt, instance as u64)? as i32);
    if !error.is_ok() {
        return Err(hao_runtime::Error::Other(format!(
            "Image.Decompress failed ({error})"
        )));
    }
    Ok(())
}

/// Convert the image in place to `format` (one of [`format`](mod@format)'s
/// values). `Image.Convert` returns nothing: a conversion Godot can't do
/// leaves the image as it was, which [`get_format`] shows.
pub fn convert(rt: &Runtime, instance: usize, format: i64) -> Result<()> {
    CONVERT.call2(rt, instance as u64, format as u64)?;
    Ok(())
}

/// The image's pixel format, an `Image.Format` value (see [`format`](mod@format)).
pub fn get_format(rt: &Runtime, instance: usize) -> Result<i64> {
    Ok(GET_FORMAT.call1(rt, instance as u64)? as i32 as i64)
}

/// Width in pixels.
pub fn get_width(rt: &Runtime, instance: usize) -> Result<u32> {
    Ok(GET_WIDTH.call1(rt, instance as u64)? as u32)
}

/// Height in pixels.
pub fn get_height(rt: &Runtime, instance: usize) -> Result<u32> {
    Ok(GET_HEIGHT.call1(rt, instance as u64)? as u32)
}

/// Whether the image has no data.
pub fn is_empty(rt: &Runtime, instance: usize) -> Result<bool> {
    IS_EMPTY.call_as::<bool>(rt, &[instance as u64])
}

/// The managed `byte[]` of `Image.GetData()`, kept alive by a GC handle (a
/// handle for `null` when the image has no data). To read the pixels, use
/// [`extract_rgba`], which copies them out inside managed code.
pub fn get_data(rt: &Runtime, instance: usize) -> Result<ObjectHandle> {
    super::call_returning_handle(rt, &GET_DATA, &[instance as u64])
}

/// Pre-resolve all bindings so they can be called from any thread.
pub fn resolve_all(rt: &Runtime) -> Result<()> {
    rt.resolve_all(&[
        &DECOMPRESS,
        &CONVERT,
        &GET_DATA,
        &GET_FORMAT,
        &GET_WIDTH,
        &GET_HEIGHT,
        &IS_EMPTY,
    ])
}

/// Looks up and compiles what [`extract_rgba`] and [`extract_rgba_compound`]
/// call, which a thread in cooperative GC mode (a callback of
/// [`start_pump`](crate::lifecycle::start_pump), a hook on compiled code)
/// can't do: call this beforehand there. Elsewhere the first extraction does
/// it.
pub fn warm_compound(rt: &Runtime) -> Result<()> {
    resolve_all(rt)?;
    super::rendering_server::resolve_all(rt)?;
    rt.warm_try_call()
}

/// Calls `method`, an `int` method of the image without parameters.
fn call_int(rt: &Runtime, method: &Binding, image: &ObjectHandle) -> Result<i32> {
    let entry = method.resolve(rt)?;
    // SAFETY: the caller names a method of `Godot.Image` returning an `int` or
    // an enum, and `image` is one.
    Ok(unsafe { rt.call_on_handle(entry, image, &[]) }? as i32)
}

/// The size and RGBA8 pixels of a `Godot.Image`: decompresses it (if
/// compressed), converts it in place and copies the bytes out. The image and
/// its bytes stay in handles from one step to the next, since each step lets
/// the collector run.
fn extract(rt: &Runtime, image: &ObjectHandle) -> Result<(u32, u32, Vec<u8>)> {
    if rt.backend() != Backend::CoreClr {
        return Err(Error::UnsupportedOnBackend {
            backend: rt.backend(),
            op: "reading an image's pixels",
        });
    }
    if image.is_null() {
        return Err(Error::Other("the image is null".into()));
    }
    // An image that isn't compressed answers with an error code. Whether the
    // image could be converted shows in its format afterwards.
    call_int(rt, &DECOMPRESS, image)?;
    let convert = CONVERT.resolve(rt)?;
    // SAFETY: `void Image.Convert(Image.Format)`, on the image.
    unsafe { rt.call_on_handle(convert, image, &[format::RGBA8 as u64]) }?;
    let converted = call_int(rt, &GET_FORMAT, image)?;
    if i64::from(converted) != format::RGBA8 {
        return Err(Error::Other(format!(
            "an image of format {converted} can't be converted to RGBA8"
        )));
    }
    let width = call_int(rt, &GET_WIDTH, image)?;
    let height = call_int(rt, &GET_HEIGHT, image)?;
    let (Ok(width), Ok(height)) = (u32::try_from(width), u32::try_from(height)) else {
        return Err(Error::Other(format!("an image of {width}x{height}")));
    };
    if width == 0 || height == 0 {
        return Err(Error::Other("the image has no pixels".into()));
    }
    let get_data = GET_DATA.resolve(rt)?;
    // SAFETY: `byte[] Image.GetData()`, on the image.
    let data = unsafe { rt.call_on_handle_returning_handle(get_data, image, &[]) }?;
    let pixels = copy_bytes(&data, width as usize * height as usize * 4)?;
    Ok((width, height, pixels))
}

/// The first `count` bytes of the `byte[]` behind `array`.
fn copy_bytes(array: &ObjectHandle, count: usize) -> Result<Vec<u8>> {
    /// Where a 64-bit CoreCLR keeps an array's length and its first element.
    const LENGTH: usize = 8;
    const FIRST_ELEMENT: usize = 16;

    let array = array.pin()?;
    if array.address() == 0 {
        return Err(Error::Other("the image has no data".into()));
    }
    // SAFETY: a live array, held in place by `array`.
    let length = unsafe { *((array.address() + LENGTH) as *const u32) } as usize;
    // Mipmaps, where the image has them, follow the image itself.
    if length < count {
        return Err(Error::Other(format!(
            "the image has {length} bytes of data, not {count}"
        )));
    }
    // SAFETY: the array has at least `count` elements of one byte, and stays
    // where it is until `array` is dropped.
    let bytes = unsafe {
        std::slice::from_raw_parts((array.address() + FIRST_ELEMENT) as *const u8, count)
    };
    Ok(bytes.to_vec())
}

/// Reads a Godot texture back from the GPU by RID and returns `(width,
/// height, rgba_pixels)`, without mipmaps. No object address is held from one
/// step to the next, so collections may run meanwhile.
pub fn extract_rgba_compound(rt: &Runtime, rid: u64) -> Result<(u32, u32, Vec<u8>)> {
    let texture_2d_get = super::rendering_server::TEXTURE_2D_GET.resolve(rt)?;
    // SAFETY: `static Image RenderingServer.Texture2DGet(Rid)`, whose
    // argument is a struct of one `ulong`.
    let image = unsafe { rt.call_returning_handle(texture_2d_get, &[rid]) }?;
    if image.is_null() {
        return Err(Error::Other(format!(
            "RenderingServer.Texture2DGet returned null for texture {rid:#x}"
        )));
    }
    extract(rt, &image)
}

/// Extract RGBA8 pixel data from a Godot Image: decompresses it (if
/// compressed), converts it to RGBA8 in place and copies the bytes out,
/// without mipmaps. The address is used once, to root the image: what follows
/// may collect.
///
/// Returns `(width, height, rgba_pixels)` or an error.
pub fn extract_rgba(rt: &Runtime, instance: usize) -> Result<(u32, u32, Vec<u8>)> {
    // SAFETY: as every wrapper here, this takes the address of a live
    // `Godot.Image`, or 0.
    let image = unsafe { ObjectHandle::from_object_address(rt, instance) }?;
    extract(rt, &image)
}
