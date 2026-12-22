//! `Godot.Image` — format conversion, decompression, pixel data.

use hao_runtime::{ObjectHandle, Result, Runtime};

use super::image_interop::{ExtractHeader, ImageSource};
use super::GodotType;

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

/// Builds, loads and resolves the compound extraction methods behind
/// [`extract_rgba`] and [`extract_rgba_compound`], caching their entry points.
/// Doing that looks methods up, which a thread in cooperative GC mode (a
/// callback of [`start_pump`](crate::lifecycle::start_pump)) can't do: call
/// this beforehand there. Elsewhere the first extraction does it.
pub fn warm_compound(rt: &Runtime) -> Result<()> {
    super::image_interop::warm(rt)
}

/// The pixel bytes the first attempt has room for; a larger image is fetched
/// again with the size its header reports.
const FIRST_PIXEL_CAPACITY: usize = 16 * 1024 * 1024;
/// The largest image extracted.
const MAX_PIXEL_CAPACITY: usize = 256 * 1024 * 1024;

/// Runs the compound extraction for `source` and returns `(width, height,
/// rgba_pixels)`.
fn extract(rt: &Runtime, source: ImageSource) -> Result<(u32, u32, Vec<u8>)> {
    let header_size = std::mem::size_of::<ExtractHeader>();
    let mut pixel_capacity = FIRST_PIXEL_CAPACITY;
    loop {
        // Not zeroed: the pages the extraction doesn't write are never touched.
        let mut buffer: Vec<u8> = Vec::with_capacity(header_size + pixel_capacity);
        // An error other than an overflow leaves the header as it is here.
        buffer.resize(header_size, 0);
        // SAFETY: the buffer has `header_size + pixel_capacity` bytes of
        // capacity, and the source is what the caller vouched for.
        let extracted = unsafe {
            super::image_interop::extract_image_rgba(
                rt,
                source,
                buffer.as_mut_ptr(),
                buffer.capacity(),
            )
        };
        // SAFETY: the header's bytes are initialised.
        let header: ExtractHeader = unsafe { std::ptr::read_unaligned(buffer.as_ptr().cast()) };
        let pixel_len = usize::try_from(header.data_len).unwrap_or(0);
        match extracted {
            Ok(()) => {
                if header.width <= 0 || header.height <= 0 {
                    return Err(hao_runtime::Error::Other(
                        "image has zero dimensions".into(),
                    ));
                }
                if pixel_len > pixel_capacity {
                    return Err(hao_runtime::Error::Other(format!(
                        "image extraction reported {pixel_len} bytes in a buffer of {pixel_capacity}"
                    )));
                }
                // SAFETY: the extraction wrote `pixel_len` bytes after the header.
                unsafe { buffer.set_len(header_size + pixel_len) };
                // Moves the pixels down over the header, in place.
                buffer.drain(..header_size);
                buffer.shrink_to_fit();
                return Ok((header.width as u32, header.height as u32, buffer));
            }
            // On an overflow the header carries the length needed.
            Err(_) if pixel_len > pixel_capacity && pixel_len <= MAX_PIXEL_CAPACITY => {
                pixel_capacity = pixel_len;
            }
            Err(error) => return Err(error),
        }
    }
}

/// Extract RGBA8 pixel data from a Godot texture by RID, using a compound
/// managed call that keeps the thread in cooperative GC mode throughout, so
/// no object address is held where the collector could move it.
///
/// Returns `(width, height, rgba_pixels)`.
pub fn extract_rgba_compound(rt: &Runtime, rid: u64) -> Result<(u32, u32, Vec<u8>)> {
    extract(rt, ImageSource::TextureRid(rid))
}

/// Extract RGBA8 pixel data from a Godot Image: decompresses it (if
/// compressed), converts it to RGBA8 in place and copies the bytes out, all
/// in one managed call, so the image's address is used once.
///
/// Returns `(width, height, rgba_pixels)` or an error.
pub fn extract_rgba(rt: &Runtime, instance: usize) -> Result<(u32, u32, Vec<u8>)> {
    if instance == 0 {
        return Err(hao_runtime::Error::Other("the image is null".into()));
    }
    let (width, height, pixels) = extract(rt, ImageSource::Image(instance))?;
    let expected = width as usize * height as usize * 4;
    if pixels.len() != expected {
        return Err(hao_runtime::Error::Other(format!(
            "data length mismatch: got {} expected {expected}",
            pixels.len()
        )));
    }
    Ok((width, height, pixels))
}
