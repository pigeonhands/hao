//! `UnityEngine.Texture` / `Texture2D` / `RenderTexture` / `Sprite`, and reading
//! a texture's pixels back to the CPU as top-down RGBA8.
//!
//! A game's textures are usually not CPU-readable: an asset imported without
//! Read/Write enabled only lives on the GPU, so `Texture2D.GetPixels32` throws.
//! [`Texture::read_rgba`] reads those through the GPU instead: blit the texture
//! into a temporary `RenderTexture`, make it active, `ReadPixels` it into a
//! fresh readable `Texture2D`, and read that. [`Texture2D::read_rgba`] takes the
//! direct `GetPixels32` route when the texture happens to be readable, and
//! [`Sprite::read_rgba`] crops the result to the sprite's rectangle when the
//! sprite sits in an atlas.
//!
//! Every call here goes through the runtime's reflective invoke
//! ([`Binding::invoke`](hao_runtime::binding::Binding::invoke)): `ReadPixels`
//! takes a `Rect` by value and `Sprite.textureRect` returns one, which the
//! invoke path marshals the same way on every platform, and a Unity exception
//! surfaces as an error instead of a crash.
//!
//! **Main thread only.** Unity's rendering and texture API must be called from
//! the engine's main thread (a hook on a per-frame game method, not an overlay's
//! render callback).

use hao_runtime::{Error, InvokeArg, Result, Runtime};

use super::{UnityObject, UnityType};

hao_runtime::bindings! {
    TEXTURE_GET_WIDTH:     UnityType::Texture,       "get_width"        0;
    TEXTURE_GET_HEIGHT:    UnityType::Texture,       "get_height"       0;
    TEXTURE_IS_READABLE:   UnityType::Texture,       "get_isReadable"   0;
    TEXTURE2D_CTOR:        UnityType::Texture2D,     ".ctor"            2;
    TEXTURE2D_READ_PIXELS: UnityType::Texture2D,     "ReadPixels"       3;
    TEXTURE2D_PIXELS32:    UnityType::Texture2D,     "GetPixels32"      0;
    RT_GET_TEMPORARY:      UnityType::RenderTexture, "GetTemporary"     3;
    RT_RELEASE_TEMPORARY:  UnityType::RenderTexture, "ReleaseTemporary" 1;
    RT_GET_ACTIVE:         UnityType::RenderTexture, "get_active"       0;
    RT_SET_ACTIVE:         UnityType::RenderTexture, "set_active"       1;
    SPRITE_GET_TEXTURE:    UnityType::Sprite,        "get_texture"      0;
    SPRITE_GET_RECT:       UnityType::Sprite,        "get_textureRect"  0;
    SPRITE_GET_PACKED:     UnityType::Sprite,        "get_packed"       0;
}

hao_runtime::bindings! {
    // Blit(Texture, RenderTexture): Blit(Texture, Material) has the same
    // parameter count, so the overload is picked by its parameter types.
    BLIT: UnityType::Graphics, "Blit" ("UnityEngine.Texture", "UnityEngine.RenderTexture");
}

/// Mono's managed-array layout on 64-bit: `MonoObject` header (16 bytes), the
/// bounds pointer (8), then `max_length` (8), then the elements.
const ARRAY_LENGTH_OFFSET: usize = 24;
const ARRAY_DATA_OFFSET: usize = 32;

/// The largest texture [`Texture::read_rgba`] will read back, in pixels per
/// side, so a bogus size can't request a huge allocation.
pub const MAX_READBACK_SIDE: i32 = 4096;

/// A `UnityEngine.Rect`: position and size, in Unity's bottom-up pixel space
/// for texture rectangles.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rect {
    /// Left edge.
    pub x: f32,
    /// Bottom edge (Unity's y axis points up).
    pub y: f32,
    /// Width.
    pub width: f32,
    /// Height.
    pub height: f32,
}

impl Rect {
    /// The field bytes in declaration order, for passing a `Rect` by value.
    fn to_bytes(self) -> [u8; 16] {
        let mut out = [0u8; 16];
        for (i, v) in [self.x, self.y, self.width, self.height].iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
        }
        out
    }
}

/// Decoded pixels: RGBA8, rows top-down, `width * height * 4` bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// RGBA8 bytes, first row at the top.
    pub rgba: Vec<u8>,
}

/// A managed `UnityEngine.Texture` (any texture kind), held by object address.
#[repr(transparent)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Texture(pub(crate) usize);

/// A managed `UnityEngine.Texture2D`, held by object address.
#[repr(transparent)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Texture2D(pub(crate) usize);

/// A managed `UnityEngine.RenderTexture`, held by object address.
#[repr(transparent)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RenderTexture(pub(crate) usize);

/// A managed `UnityEngine.Sprite`, held by object address.
#[repr(transparent)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sprite(pub(crate) usize);

/// Reads an `int` from a boxed invoke return.
fn unbox_i32(rt: &Runtime, boxed: usize) -> Result<i32> {
    // SAFETY: the callers pass the boxed `int` an invoke returned.
    unsafe { hao_runtime::memory::read_at::<i32>(rt.unbox(boxed)?) }
}

/// Reads a `bool` from a boxed invoke return.
fn unbox_bool(rt: &Runtime, boxed: usize) -> Result<bool> {
    // SAFETY: the callers pass the boxed `bool` an invoke returned.
    Ok(unsafe { hao_runtime::memory::read_at::<u8>(rt.unbox(boxed)?) }? != 0)
}

fn non_null(addr: usize, what: &str) -> Result<usize> {
    if addr == 0 {
        Err(Error::Memory(format!("{what} is null")))
    } else {
        Ok(addr)
    }
}

impl Texture {
    /// Wrap a managed `Texture` address (0 is the null reference).
    ///
    /// # Safety
    /// `addr` is 0 or the address of a live object of this type (or of a
    /// subclass): the wrapper's methods call into the runtime with it.
    pub const unsafe fn from_addr(addr: usize) -> Self {
        Self(addr)
    }

    /// The managed object's address; 0 for the null reference.
    pub const fn addr(&self) -> usize {
        self.0
    }

    /// Width in pixels.
    pub fn width(&self, rt: &Runtime) -> Result<i32> {
        unbox_i32(
            rt,
            TEXTURE_GET_WIDTH.invoke(rt, non_null(self.0, "texture")?, &[])?,
        )
    }

    /// Height in pixels.
    pub fn height(&self, rt: &Runtime) -> Result<i32> {
        unbox_i32(
            rt,
            TEXTURE_GET_HEIGHT.invoke(rt, non_null(self.0, "texture")?, &[])?,
        )
    }

    /// Whether the pixels have a CPU copy (Read/Write enabled on import).
    pub fn is_readable(&self, rt: &Runtime) -> Result<bool> {
        unbox_bool(
            rt,
            TEXTURE_IS_READABLE.invoke(rt, non_null(self.0, "texture")?, &[])?,
        )
    }

    /// Reads the texture's pixels back through the GPU (see the module docs),
    /// which works whether or not it is CPU-readable. Main thread only.
    pub fn read_rgba(&self, rt: &Runtime) -> Result<Image> {
        let (w, h) = (self.width(rt)?, self.height(rt)?);
        check_size(w, h)?;
        let bottom_up = gpu_readback(rt, self.0, w, h)?;
        Ok(Image {
            width: w as u32,
            height: h as u32,
            rgba: flip_rows(&bottom_up, w as usize, h as usize),
        })
    }
}

impl Texture2D {
    /// Wrap a managed `Texture2D` address (0 is the null reference).
    ///
    /// # Safety
    /// `addr` is 0 or the address of a live object of this type (or of a
    /// subclass): the wrapper's methods call into the runtime with it.
    pub const unsafe fn from_addr(addr: usize) -> Self {
        Self(addr)
    }

    /// The managed object's address; 0 for the null reference.
    pub const fn addr(&self) -> usize {
        self.0
    }

    /// This texture as its `Texture` base.
    pub const fn as_texture(&self) -> Texture {
        Texture(self.0)
    }

    /// Allocates a new readable `w`×`h` RGBA32 `Texture2D`
    /// (`new Texture2D(w, h)`). It is a native Unity object: [`destroy`](UnityObject::destroy)
    /// it when done, the GC won't free the GPU side.
    pub fn new(rt: &Runtime, width: i32, height: i32) -> Result<Self> {
        let obj = rt.new_object(
            UnityType::Texture2D.module(),
            UnityType::Texture2D.full_name(),
        )?;
        TEXTURE2D_CTOR.invoke(rt, obj, &[InvokeArg::I32(width), InvokeArg::I32(height)])?;
        Ok(Self(obj))
    }

    /// Copies `source` from the active `RenderTexture` into this texture at
    /// (`dest_x`, `dest_y`) (`Texture2D.ReadPixels`).
    pub fn read_pixels(&self, rt: &Runtime, source: Rect, dest_x: i32, dest_y: i32) -> Result<()> {
        let rect = source.to_bytes();
        TEXTURE2D_READ_PIXELS.invoke(
            rt,
            non_null(self.0, "texture")?,
            &[
                InvokeArg::Value(&rect),
                InvokeArg::I32(dest_x),
                InvokeArg::I32(dest_y),
            ],
        )?;
        Ok(())
    }

    /// The CPU copy's pixels as RGBA8, bottom row first (Unity's order),
    /// via `GetPixels32`. Fails if the texture isn't readable.
    pub fn pixels32(&self, rt: &Runtime) -> Result<Vec<u8>> {
        let array = TEXTURE2D_PIXELS32.invoke(rt, non_null(self.0, "texture")?, &[])?;
        let array = non_null(array, "GetPixels32 result")?;
        // SAFETY: `GetPixels32` returned a live `Color32[]`; Color32 is 4
        // bytes (r, g, b, a).
        unsafe {
            let len = hao_runtime::memory::read_at::<u64>(array + ARRAY_LENGTH_OFFSET)? as usize;
            hao_runtime::memory::read_bytes_at(array, ARRAY_DATA_OFFSET as i64, len * 4)
        }
    }

    /// The pixels as top-down RGBA8: straight from the CPU copy when the
    /// texture is readable, otherwise through the GPU
    /// ([`Texture::read_rgba`]). Main thread only.
    pub fn read_rgba(&self, rt: &Runtime) -> Result<Image> {
        let tex = self.as_texture();
        if !tex.is_readable(rt)? {
            return tex.read_rgba(rt);
        }
        let (w, h) = (tex.width(rt)?, tex.height(rt)?);
        check_size(w, h)?;
        let bottom_up = self.pixels32(rt)?;
        if bottom_up.len() != (w * h * 4) as usize {
            return Err(Error::Other(format!(
                "GetPixels32 returned {} bytes for a {w}x{h} texture",
                bottom_up.len()
            )));
        }
        Ok(Image {
            width: w as u32,
            height: h as u32,
            rgba: flip_rows(&bottom_up, w as usize, h as usize),
        })
    }
}

impl RenderTexture {
    /// Wrap a managed `RenderTexture` address (0 is the null reference).
    ///
    /// # Safety
    /// `addr` is 0 or the address of a live object of this type (or of a
    /// subclass): the wrapper's methods call into the runtime with it.
    pub const unsafe fn from_addr(addr: usize) -> Self {
        Self(addr)
    }

    /// The managed object's address; 0 for the null reference.
    pub const fn addr(&self) -> usize {
        self.0
    }

    /// A pooled temporary `w`×`h` render texture with no depth buffer and the
    /// default color format (`RenderTexture.GetTemporary(w, h, 0)`). Hand it
    /// back with [`release_temporary`](Self::release_temporary).
    pub fn temporary(rt: &Runtime, width: i32, height: i32) -> Result<Self> {
        let obj = RT_GET_TEMPORARY.invoke(
            rt,
            0,
            &[
                InvokeArg::I32(width),
                InvokeArg::I32(height),
                InvokeArg::I32(0),
            ],
        )?;
        Ok(Self(non_null(obj, "GetTemporary result")?))
    }

    /// Returns a [`temporary`](Self::temporary) texture to Unity's pool.
    pub fn release_temporary(&self, rt: &Runtime) -> Result<()> {
        RT_RELEASE_TEMPORARY.invoke(rt, 0, &[InvokeArg::Object(self.0)])?;
        Ok(())
    }

    /// The render target `ReadPixels` reads from (`RenderTexture.active`);
    /// null (address 0) for the screen.
    pub fn active(rt: &Runtime) -> Result<Self> {
        Ok(Self(RT_GET_ACTIVE.invoke(rt, 0, &[])?))
    }

    /// Makes `target` the active render target (0 for the screen).
    pub fn set_active(rt: &Runtime, target: RenderTexture) -> Result<()> {
        RT_SET_ACTIVE.invoke(rt, 0, &[InvokeArg::Object(target.0)])?;
        Ok(())
    }

    /// This render texture as its `Texture` base.
    pub const fn as_texture(&self) -> Texture {
        Texture(self.0)
    }
}

/// `UnityEngine.Graphics` — static GPU helpers.
pub struct Graphics;

impl Graphics {
    /// Copies `source` into `dest` on the GPU, converting the format
    /// (`Graphics.Blit(Texture, RenderTexture)`).
    pub fn blit(rt: &Runtime, source: Texture, dest: RenderTexture) -> Result<()> {
        BLIT.invoke(
            rt,
            0,
            &[InvokeArg::Object(source.0), InvokeArg::Object(dest.0)],
        )?;
        Ok(())
    }
}

impl Sprite {
    /// Wrap a managed `Sprite` address (0 is the null reference).
    ///
    /// # Safety
    /// `addr` is 0 or the address of a live object of this type (or of a
    /// subclass): the wrapper's methods call into the runtime with it.
    pub const unsafe fn from_addr(addr: usize) -> Self {
        Self(addr)
    }

    /// The managed object's address; 0 for the null reference.
    pub const fn addr(&self) -> usize {
        self.0
    }

    /// The texture holding the sprite's pixels (an atlas when packed).
    pub fn texture(&self, rt: &Runtime) -> Result<Texture2D> {
        let tex = SPRITE_GET_TEXTURE.invoke(rt, non_null(self.0, "sprite")?, &[])?;
        Ok(Texture2D(non_null(tex, "sprite texture")?))
    }

    /// Whether the sprite is packed into an atlas.
    pub fn packed(&self, rt: &Runtime) -> Result<bool> {
        unbox_bool(
            rt,
            SPRITE_GET_PACKED.invoke(rt, non_null(self.0, "sprite")?, &[])?,
        )
    }

    /// The sprite's rectangle within [`texture`](Self::texture), in pixels,
    /// bottom-up (`Sprite.textureRect`).
    pub fn texture_rect(&self, rt: &Runtime) -> Result<Rect> {
        let boxed = SPRITE_GET_RECT.invoke(rt, non_null(self.0, "sprite")?, &[])?;
        // SAFETY: `textureRect` returned a boxed `Rect`.
        unsafe { hao_runtime::memory::read_at::<Rect>(rt.unbox(non_null(boxed, "textureRect")?)?) }
    }

    /// The sprite's pixels as top-down RGBA8: its texture read back (see
    /// [`Texture2D::read_rgba`]), cropped to [`texture_rect`](Self::texture_rect)
    /// when that is smaller than the texture (an atlas). Main thread only.
    pub fn read_rgba(&self, rt: &Runtime) -> Result<Image> {
        let full = self.texture(rt)?.read_rgba(rt)?;
        // `textureRect` throws for tightly packed (non-rect) atlas sprites;
        // fall back to the whole texture then.
        let rect = match self.texture_rect(rt) {
            Ok(r) => r,
            Err(Error::Managed { .. }) => return Ok(full),
            Err(e) => return Err(e),
        };
        Ok(crop_top_down(&full, rect))
    }
}

fn check_size(w: i32, h: i32) -> Result<()> {
    if w <= 0 || h <= 0 || w > MAX_READBACK_SIDE || h > MAX_READBACK_SIDE {
        return Err(Error::Other(format!("texture size {w}x{h} out of range")));
    }
    Ok(())
}

/// Blits `texture` into a temporary render texture and reads it back into a
/// scratch readable `Texture2D`; returns its bottom-up RGBA8 pixels. The
/// previous active render target is restored, and the temporary and scratch
/// texture are released, on every path.
fn gpu_readback(rt: &Runtime, texture: usize, w: i32, h: i32) -> Result<Vec<u8>> {
    /// Undoes the readback's side effects when it goes out of scope.
    struct Cleanup<'a> {
        rt: &'a Runtime,
        previous: RenderTexture,
        temporary: Option<RenderTexture>,
        scratch: Option<Texture2D>,
    }
    impl Drop for Cleanup<'_> {
        fn drop(&mut self) {
            // Best effort: a failure here has nowhere useful to go.
            let _ = RenderTexture::set_active(self.rt, self.previous);
            if let Some(tmp) = self.temporary {
                let _ = tmp.release_temporary(self.rt);
            }
            if let Some(scratch) = self.scratch {
                let _ = UnityObject(scratch.0).destroy(self.rt);
            }
        }
    }

    let mut cleanup = Cleanup {
        rt,
        previous: RenderTexture::active(rt)?,
        temporary: None,
        scratch: None,
    };
    let tmp = RenderTexture::temporary(rt, w, h)?;
    cleanup.temporary = Some(tmp);
    Graphics::blit(rt, Texture(texture), tmp)?;
    RenderTexture::set_active(rt, tmp)?;
    // The scratch texture's address lives in `cleanup` on this stack frame,
    // which Unity's conservative (Boehm) collector scans, so it stays alive
    // across the invokes below.
    let scratch = Texture2D::new(rt, w, h)?;
    cleanup.scratch = Some(scratch);
    scratch.read_pixels(
        rt,
        Rect {
            x: 0.0,
            y: 0.0,
            width: w as f32,
            height: h as f32,
        },
        0,
        0,
    )?;
    let pixels = scratch.pixels32(rt)?;
    if pixels.len() != (w * h * 4) as usize {
        return Err(Error::Other(format!(
            "readback returned {} bytes for {w}x{h}",
            pixels.len()
        )));
    }
    Ok(pixels)
}

/// Reverses the row order of a `width`×`height` RGBA8 buffer (Unity's
/// bottom-up rows to the top-down rows image consumers expect).
pub fn flip_rows(rgba: &[u8], width: usize, height: usize) -> Vec<u8> {
    let stride = width * 4;
    let mut out = Vec::with_capacity(stride * height);
    for row in rgba.chunks_exact(stride).take(height).rev() {
        out.extend_from_slice(row);
    }
    out
}

/// Crops a top-down image to `rect`, given in Unity's bottom-up pixel space.
/// The rectangle is rounded to whole pixels and clamped to the image; an empty
/// or full-size rectangle returns the image unchanged.
pub fn crop_top_down(image: &Image, rect: Rect) -> Image {
    let (iw, ih) = (image.width as i64, image.height as i64);
    let x0 = (rect.x.round() as i64).clamp(0, iw);
    let y0 = (rect.y.round() as i64).clamp(0, ih);
    let x1 = ((rect.x + rect.width).round() as i64).clamp(x0, iw);
    let y1 = ((rect.y + rect.height).round() as i64).clamp(y0, ih);
    let (cw, ch) = (x1 - x0, y1 - y0);
    if cw == 0 || ch == 0 || (cw == iw && ch == ih) {
        return image.clone();
    }
    // Bottom-up rows [y0, y1) are top-down rows [ih - y1, ih - y0).
    let stride = (iw * 4) as usize;
    let mut rgba = Vec::with_capacity((cw * ch * 4) as usize);
    for row in (ih - y1)..(ih - y0) {
        let start = row as usize * stride + x0 as usize * 4;
        rgba.extend_from_slice(&image.rgba[start..start + cw as usize * 4]);
    }
    Image {
        width: cw as u32,
        height: ch as u32,
        rgba,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A `w`×`h` image whose pixel (x, row) is `[x, row, 0, 255]`, rows
    /// top-down.
    fn grid(w: u32, h: u32) -> Image {
        let mut rgba = Vec::new();
        for row in 0..h {
            for x in 0..w {
                rgba.extend_from_slice(&[x as u8, row as u8, 0, 255]);
            }
        }
        Image {
            width: w,
            height: h,
            rgba,
        }
    }

    #[test]
    fn flip_rows_reverses_rows_only() {
        let img = grid(2, 3);
        let flipped = flip_rows(&img.rgba, 2, 3);
        // First output row is the last input row, pixels in the same order.
        assert_eq!(&flipped[0..8], &[0, 2, 0, 255, 1, 2, 0, 255]);
        assert_eq!(&flipped[16..24], &[0, 0, 0, 255, 1, 0, 0, 255]);
        assert_eq!(flip_rows(&flipped, 2, 3), img.rgba);
    }

    #[test]
    fn crop_uses_bottom_up_rect() {
        let img = grid(4, 4);
        // Bottom-left 2x1 in Unity space = top-down row 3, x 0..2.
        let c = crop_top_down(
            &img,
            Rect {
                x: 0.0,
                y: 0.0,
                width: 2.0,
                height: 1.0,
            },
        );
        assert_eq!((c.width, c.height), (2, 1));
        assert_eq!(c.rgba, vec![0, 3, 0, 255, 1, 3, 0, 255]);
        // Top-right 1x2 = top-down rows 0..2, x 3.
        let c = crop_top_down(
            &img,
            Rect {
                x: 3.0,
                y: 2.0,
                width: 1.0,
                height: 2.0,
            },
        );
        assert_eq!(c.rgba, vec![3, 0, 0, 255, 3, 1, 0, 255]);
    }

    #[test]
    fn crop_full_or_empty_rect_is_identity() {
        let img = grid(3, 2);
        let full = Rect {
            x: 0.0,
            y: 0.0,
            width: 3.0,
            height: 2.0,
        };
        assert_eq!(crop_top_down(&img, full), img);
        assert_eq!(crop_top_down(&img, Rect::default()), img);
        // Out-of-range rectangles clamp to the image.
        let huge = Rect {
            x: -5.0,
            y: -5.0,
            width: 50.0,
            height: 50.0,
        };
        assert_eq!(crop_top_down(&img, huge), img);
    }

    #[test]
    fn rect_bytes_are_four_le_floats() {
        let r = Rect {
            x: 1.0,
            y: 2.0,
            width: 3.0,
            height: 4.0,
        };
        let b = r.to_bytes();
        assert_eq!(f32::from_le_bytes(b[8..12].try_into().unwrap()), 3.0);
        assert_eq!(std::mem::size_of::<Rect>(), 16);
    }
}
