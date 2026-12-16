//! `Godot.Image` — format conversion, decompression, pixel data.

use std::ffi::c_void;

use hao_runtime::{Result, Runtime};

use super::GodotType;

/// `Godot.Image`'s bound methods, with signatures from GodotSharp's
/// metadata (see [`GodotType`](super::GodotType)).
#[allow(clippy::enum_variant_names)]
#[derive(hao::MethodRegistry)]
#[registry(on = GodotType::Image)]
enum ImageMethod {
    #[sig(instance "Decompress" () -> { GodotType::Error })]
    Decompress,
    #[sig(instance "Convert" ({ GodotType::ImageFormat }) -> void)]
    Convert,
    #[sig(instance "GetData" () -> [u8])]
    GetData,
    #[sig(instance "GetFormat" () -> { GodotType::ImageFormat })]
    GetFormat,
    #[sig(instance "GetWidth" () -> i32)]
    GetWidth,
    #[sig(instance "GetHeight" () -> i32)]
    GetHeight,
    #[sig(instance "IsEmpty" () -> bool)]
    IsEmpty,
}

crate::bindings! {
    DECOMPRESS: ImageMethod::Decompress;
    CONVERT: ImageMethod::Convert;
    GET_DATA: ImageMethod::GetData;
    GET_FORMAT: ImageMethod::GetFormat;
    GET_WIDTH: ImageMethod::GetWidth;
    GET_HEIGHT: ImageMethod::GetHeight;
    IS_EMPTY: ImageMethod::IsEmpty;
}

/// Godot Image.Format enum values.
pub mod format {
    /// `FORMAT_RGBA8`: four 8-bit channels per pixel.
    pub const RGBA8: i64 = 5;
}

/// Decompress a compressed (e.g. VRAM or BasisU) image in place; an
/// uncompressed one is left alone. Fails with Godot's error code.
pub fn decompress(rt: &Runtime, instance: usize) -> Result<()> {
    let err = DECOMPRESS.call1(rt, instance as u64)?;
    if err != 0 {
        return Err(hao_runtime::Error::Other(format!(
            "Image.Decompress failed (godot error {err})"
        )));
    }
    Ok(())
}

/// Convert the image in place to `format` (one of [`format`](mod@format)'s values).
/// Fails with Godot's error code.
pub fn convert(rt: &Runtime, instance: usize, format: i64) -> Result<()> {
    let err = CONVERT.call2(rt, instance as u64, format as u64)?;
    if err != 0 {
        return Err(hao_runtime::Error::Other(format!(
            "Image.Convert failed (godot error {err})"
        )));
    }
    Ok(())
}

/// The image's pixel format, an `Image.Format` value (see [`format`](mod@format)).
pub fn get_format(rt: &Runtime, instance: usize) -> Result<u64> {
    GET_FORMAT.call1(rt, instance as u64)
}

/// Width in pixels.
pub fn get_width(rt: &Runtime, instance: usize) -> Result<u64> {
    GET_WIDTH.call1(rt, instance as u64)
}

/// Height in pixels.
pub fn get_height(rt: &Runtime, instance: usize) -> Result<u64> {
    GET_HEIGHT.call1(rt, instance as u64)
}

/// Nonzero when the image has no data.
pub fn is_empty(rt: &Runtime, instance: usize) -> Result<u64> {
    IS_EMPTY.call1(rt, instance as u64)
}

/// Returns a pointer to the managed `byte[]` from `Image.GetData()`.
pub fn get_data(rt: &Runtime, instance: usize) -> Result<*const c_void> {
    GET_DATA.call_ptr(rt, &[instance as u64])
}

/// Pre-resolve all bindings so they can be called from any thread.
pub fn resolve_all(rt: &Runtime) -> Result<()> {
    DECOMPRESS.resolve(rt)?;
    CONVERT.resolve(rt)?;
    GET_DATA.resolve(rt)?;
    GET_FORMAT.resolve(rt)?;
    GET_WIDTH.resolve(rt)?;
    GET_HEIGHT.resolve(rt)?;
    IS_EMPTY.resolve(rt)?;
    Ok(())
}

/// Builds, loads and resolves the compound `ExtractImageRgba` method,
/// caching its JIT entry pointer. Must be called off the Godot main thread
/// (resolution uses UCO Hao.Loader methods that cannot run in the game
/// thread's cooperative GC mode); afterwards [`extract_rgba_compound`] makes
/// only a raw native call and is safe from the game thread.
pub fn warm_compound(rt: &Runtime) -> Result<()> {
    super::image_interop::warm(rt)
}

/// Read the managed `byte[]` returned by `Image.GetData()` into a `Vec<u8>`.
///
/// # Safety
/// `arr` must be a valid pointer to a .NET `byte[]` on the managed heap.
unsafe fn read_managed_byte_array(arr: *const c_void) -> Result<Vec<u8>> {
    // .NET byte[] layout: [MethodTable*:8][Length:4][pad:4][data...]
    let len = *(arr as *const u8).add(8).cast::<i32>() as usize;
    let data_ptr = (arr as *const u8).add(16);
    Ok(std::slice::from_raw_parts(data_ptr, len).to_vec())
}

/// Extract RGBA8 pixel data from a Godot texture by RID, using a compound
/// managed call that keeps the thread in cooperative GC mode throughout.
///
/// This avoids the GC compaction bug where managed Image pointers are
/// invalidated between individual `rt.invoke()` calls.
pub fn extract_rgba_compound(rt: &Runtime, rid: u64) -> Result<(u32, u32, Vec<u8>)> {
    use super::image_interop::ExtractHeader;

    let header_size = std::mem::size_of::<ExtractHeader>();
    // Start with a modest pixel budget; large atlases (e.g. card portrait
    // sheets) exceed it. The extraction writes the real header (including
    // data_len) even when the pixel buffer overflows, so on overflow we
    // reallocate to the exact size and retry once.
    let mut cap = 16 * 1024 * 1024usize;
    const MAX_CAP: usize = 256 * 1024 * 1024;

    loop {
        let mut buf = vec![0u8; header_size + cap];
        let res = super::image_interop::extract_image_rgba(rt, rid, &mut buf);
        let header: ExtractHeader = unsafe { std::ptr::read_unaligned(buf.as_ptr().cast()) };
        match res {
            Ok(()) => {
                let (w, h) = (header.width as u32, header.height as u32);
                if w == 0 || h == 0 {
                    return Err(hao_runtime::Error::Other(
                        "image has zero dimensions".into(),
                    ));
                }
                let data = buf[header_size..header_size + header.data_len as usize].to_vec();
                return Ok((w, h, data));
            }
            Err(e) => {
                // On a buffer-too-small overflow the header carries the
                // required length; any other error leaves it zero.
                let needed = header.data_len as usize;
                if needed > cap && needed <= MAX_CAP {
                    cap = needed;
                    continue;
                }
                return Err(e);
            }
        }
    }
}

/// Extract RGBA8 pixel data from a Godot Image.
///
/// Decompresses (if compressed), converts to RGBA8, and reads the raw bytes.
/// Returns `(width, height, rgba_pixels)` or an error.
pub fn extract_rgba(rt: &Runtime, instance: usize) -> Result<(u32, u32, Vec<u8>)> {
    let fmt = get_format(rt, instance)?;
    let w = get_width(rt, instance)? as u32;
    let h = get_height(rt, instance)? as u32;
    if fmt != format::RGBA8 as u64 {
        decompress(rt, instance)?;
        let fmt_after = get_format(rt, instance)?;
        if fmt_after != format::RGBA8 as u64 {
            convert(rt, instance, format::RGBA8)?;
        }
    }
    if w == 0 || h == 0 {
        return Err(hao_runtime::Error::Other(
            "image has zero dimensions".into(),
        ));
    }

    let arr = get_data(rt, instance)?;
    if arr.is_null() {
        return Err(hao_runtime::Error::Other("GetData returned null".into()));
    }

    let expected = (w as usize) * (h as usize) * 4;
    let data = unsafe { read_managed_byte_array(arr)? };
    if data.len() != expected {
        return Err(hao_runtime::Error::Other(format!(
            "data length mismatch: got {} expected {}",
            data.len(),
            expected
        )));
    }

    Ok((w, h, data))
}
