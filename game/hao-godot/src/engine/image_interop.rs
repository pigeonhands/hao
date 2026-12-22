//! The `Hao.Godot.Interop` helper assembly: compound managed methods that
//! perform a full image → RGBA8 extraction in one cooperative-GC scope.
//!
//! Calling Godot Image methods one `invoke` at a time holds raw managed
//! object pointers across calls while the thread sits in preemptive GC mode
//! between them — the GC can compact the heap and move the Image, and the
//! stale pointer then corrupts the next call. `ExtractImageRgba` instead
//! wraps the whole sequence (Texture2DGet → Decompress → Convert → GetWidth
//! → GetHeight → GetData → copy-out) inside a single method emitted with
//! [`callchain!`](hao::callchain): the resolved GodotSharp method pointers are
//! baked into the IL, every internal `calli` uses `SuppressGCTransition`, and
//! the thread stays cooperative from entry to exit, so the GC cannot relocate
//! anything while the managed pointers are live. `ExtractImageObjectRgba` is
//! the same sequence starting from an `Image` the caller already has.

use std::sync::OnceLock;

use hao::{
    dotnet::{
        il::ChainImports,
        module::{ModuleKind, TargetRuntime},
    },
    dotnet_class, Module,
};
use hao_runtime::{Error, Result, Runtime};

const ASSEMBLY: &str = "Hao.Godot.Interop";

/// The fixed result-buffer header, written by the chain's `returns` section
/// and read back by [`extract_rgba_compound`](super::image::extract_rgba_compound).
/// Pixel data follows immediately after.
#[repr(C)]
pub(crate) struct ExtractHeader {
    pub(crate) width: i64,
    pub(crate) height: i64,
    pub(crate) data_len: i64,
}

/// The entry points of the two extraction methods.
#[derive(Clone, Copy)]
struct Extractors {
    /// `long ExtractImageRgba(long rid, IntPtr resultPtr, long bufSize)`
    by_rid: usize,
    /// `long ExtractImageObjectRgba(long image, IntPtr resultPtr, long bufSize)`
    by_image: usize,
}

static EXTRACTORS: OnceLock<Extractors> = OnceLock::new();

/// What to extract the pixels of.
#[derive(Clone, Copy)]
pub(crate) enum ImageSource {
    /// A texture, by its RID: read back from the GPU first.
    TextureRid(u64),
    /// A managed `Godot.Image`, by address.
    Image(usize),
}

/// Builds and loads the interop assembly and resolves the extraction methods,
/// caching them. Resolution looks methods up, which a thread in cooperative
/// GC mode (a callback of [`start_pump`](crate::lifecycle::start_pump)) can't
/// do: call this beforehand there. Once warmed, [`extract_image_rgba`] only
/// makes the call.
pub(crate) fn warm(rt: &Runtime) -> Result<()> {
    resolve(rt).map(|_| ())
}

/// Calls the compound extraction method for `source`.
///
/// `result` points to `result_len` writable bytes. On success they start with
/// an [`ExtractHeader`] followed by `data_len` bytes of RGBA8 pixels; when
/// the pixels don't fit, the header alone is written.
///
/// # Safety
/// `result` is valid for writes of `result_len` bytes, and an
/// [`ImageSource::Image`] is the address of a live `Godot.Image`.
pub(crate) unsafe fn extract_image_rgba(
    rt: &Runtime,
    source: ImageSource,
    result: *mut u8,
    result_len: usize,
) -> Result<()> {
    let extractors = resolve(rt)?;
    let (entry, subject) = match source {
        ImageSource::TextureRid(rid) => (extractors.by_rid, rid),
        ImageSource::Image(image) => (extractors.by_image, image as u64),
    };
    // Entered the way the thread's GC mode allows; inside, the method's
    // SuppressGCTransition calls keep it cooperative throughout.
    let rc = unsafe { rt.invoke(entry, &[subject, result as u64, result_len as u64]) }? as i64;
    match rc {
        0 => Ok(()),
        1 => Err(Error::Other("Texture2DGet returned null".into())),
        2 => Err(Error::Other("Image.GetData returned null".into())),
        3 => Err(Error::Other(
            "result buffer too small for pixel data".into(),
        )),
        _ => Err(Error::Other(format!("image extraction error {rc}"))),
    }
}

/// Builds and loads the interop assembly on first use, then resolves the
/// methods' entry points.
fn resolve(rt: &Runtime) -> Result<Extractors> {
    if let Some(&extractors) = EXTRACTORS.get() {
        return Ok(extractors);
    }
    let major = rt
        .dotnet_major()
        .ok_or_else(|| Error::Other("compound image extraction is CoreCLR-only".into()))?;
    let module = build_assembly(rt, major)?;
    rt.load_module(&module)?;
    let entry = |method| -> Result<usize> {
        Ok(rt.method_pointer(ASSEMBLY, "Hao.Godot.Interop", method)? as usize)
    };
    let extractors = Extractors {
        by_rid: entry("ExtractImageRgba")?,
        by_image: entry("ExtractImageObjectRgba")?,
    };
    Ok(*EXTRACTORS.get_or_init(|| extractors))
}

fn hao_err(e: impl std::fmt::Display) -> Error {
    Error::Other(format!("could not build {ASSEMBLY}: {e}"))
}

fn build_assembly(rt: &Runtime, major: u16) -> Result<Module> {
    let mut module = Module::new(
        ASSEMBLY,
        ModuleKind::Dll,
        TargetRuntime::NetCoreImplementation(major),
    );

    let imports = ChainImports::resolve(&mut module).map_err(hao_err)?;

    dotnet_class! { &mut module =>
        static class "Hao.Godot".Interop {
            // Not [UnmanagedCallersOnly]: `Runtime::invoke` enters it directly
            // from a cooperative-mode thread, where a reverse-P/Invoke entry
            // would be fatal, and through an invoke helper otherwise.
            fn ExtractImageRgba(rid: i64, result_ptr: nint, buf_size: i64) -> i64 = chain {
                imports: &imports,
                methods {
                    tex2d_get: super::rendering_server::TEXTURE_2D_GET.resolve(rt)?,
                    decompress: super::image::DECOMPRESS.resolve(rt)?,
                    convert: super::image::CONVERT.resolve(rt)?,
                    get_data: super::image::GET_DATA.resolve(rt)?,
                    get_width: super::image::GET_WIDTH.resolve(rt)?,
                    get_height: super::image::GET_HEIGHT.resolve(rt)?,
                },
                consts { rgba8: super::image::format::RGBA8 },
                errors { err_null_image = 1, err_null_data = 2, err_overflow = 3 },
                chain {
                    let img = tex2d_get(rid) else err_null_image;
                    decompress(img);
                    convert(img, rgba8);
                    let w = get_width(img);
                    let h = get_height(img);
                    let arr = get_data(img) else err_null_data;
                    // .NET SZ-array layout: [MethodTable*:8][Length:4][pad:4][data…].
                    // Reading length/data directly (rather than calling
                    // Array.get_Length / Marshal.UnsafeAddrOfPinnedArrayElement)
                    // is required here: those are intrinsic/FCall methods whose
                    // function pointers cannot be invoked through the chain's
                    // unmanaged SuppressGCTransition `calli`. The GC cannot move
                    // `arr` mid-chain (cooperative mode), so the data pointer at
                    // `arr + 16` stays valid.
                    let len: i32 = *(arr + 8);
                },
                returns result_ptr: ExtractHeader {
                    width: w,
                    height: h,
                    data_len: len,
                    ..copy(arr + 16, len) within buf_size else err_overflow,
                },
            };
            fn ExtractImageObjectRgba(img: i64, result_ptr: nint, buf_size: i64) -> i64 = chain {
                imports: &imports,
                methods {
                    decompress: super::image::DECOMPRESS.resolve(rt)?,
                    convert: super::image::CONVERT.resolve(rt)?,
                    get_data: super::image::GET_DATA.resolve(rt)?,
                    get_width: super::image::GET_WIDTH.resolve(rt)?,
                    get_height: super::image::GET_HEIGHT.resolve(rt)?,
                },
                consts { rgba8: super::image::format::RGBA8 },
                errors { err_null_data = 2, err_overflow = 3 },
                chain {
                    decompress(img);
                    convert(img, rgba8);
                    let w = get_width(img);
                    let h = get_height(img);
                    let arr = get_data(img) else err_null_data;
                    let len: i32 = *(arr + 8);
                },
                returns result_ptr: ExtractHeader {
                    width: w,
                    height: h,
                    data_len: len,
                    ..copy(arr + 16, len) within buf_size else err_overflow,
                },
            };
        }
    }
    .map_err(hao_err)?;
    Ok(module)
}
