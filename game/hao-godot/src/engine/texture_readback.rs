//! A texture's pixels, whether it has a GPU texture of its own or is a region
//! of an atlas.
//!
//! `Texture2D.GetImage()` can give zeros for a texture whose pixels are only
//! on the GPU, so they are read back through the rendering server. An
//! `AtlasTexture` has no GPU texture: its RID is its atlas's. The atlas is
//! read back once, kept, and the region cut out of it.

use std::sync::Arc;

use hao_runtime::{
    Error, HandleCallArgumentKind, HandleCallResultKind, ObjectHandle, Result, Runtime,
};

use super::{atlas_cache, atlas_texture, godot_object, image, rect_call, texture2d};

/// How deep atlases are followed: an atlas may itself be a region of another.
const MAX_NESTED_ATLASES: usize = 8;

/// The pixels of a texture.
#[derive(Clone, PartialEq, Eq)]
pub struct TextureRgba {
    /// Pixels in a row.
    pub width: u32,
    /// How many rows.
    pub height: u32,
    /// Four bytes a pixel (red, green, blue, alpha), row after row from the
    /// top, without padding: `width * height * 4` in all.
    pub pixels: Vec<u8>,
}

impl std::fmt::Debug for TextureRgba {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TextureRgba")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("pixels", &format_args!("{} bytes", self.pixels.len()))
            .finish()
    }
}

/// Looks up, generates and compiles what
/// [`Texture2D::read_rgba`](crate::Texture2D::read_rgba) calls. A thread in
/// cooperative GC mode (inside a hook on compiled code, or in a callback of
/// [`start_pump`](crate::lifecycle::start_pump)) can't do that: call this
/// beforehand, from another. Elsewhere it only spares the first read the time.
///
/// `GodotSharp` has to be loaded.
pub fn warm_texture_readback(runtime: &Runtime) -> Result<()> {
    image::warm_compound(runtime)?;
    texture2d::GET_RID.resolve(runtime)?;
    atlas_texture::resolve_all(runtime)?;
    godot_object::IS_CLASS.resolve(runtime)?;
    rect_call::warm(runtime)?;
    // `bool IsClass(string)`, on a handle and with one.
    runtime.warm_handle_call(
        &[
            HandleCallArgumentKind::Handle,
            HandleCallArgumentKind::Handle,
        ],
        HandleCallResultKind::Integer,
    )
}

/// Frees the atlases [`Texture2D::read_rgba`](crate::Texture2D::read_rgba)
/// keeps, up to 256 MiB of them. The next region read from one reads it back
/// from the GPU again: call this when the game has changed an atlas's pixels,
/// or when no more textures are going to be read.
pub fn clear_atlas_cache() {
    atlas_cache::cache().clear();
}

/// Reads the pixels of the `Godot.Texture2D` behind `texture`.
pub(crate) fn read_texture(runtime: &Runtime, texture: &ObjectHandle) -> Result<TextureRgba> {
    let Some(first) = Atlas::of(runtime, texture)? else {
        return read_back(runtime, rid_of(runtime, texture)?);
    };
    // The regions from the texture's own to the outermost.
    let mut regions = vec![first.region];
    let mut whole = first.texture;
    while let Some(outer) = Atlas::of(runtime, &whole)? {
        if regions.len() == MAX_NESTED_ATLASES {
            return Err(Error::Other(format!(
                "more than {MAX_NESTED_ATLASES} atlases inside one another"
            )));
        }
        regions.push(outer.region);
        whole = outer.texture;
    }
    let atlas = read_back_atlas(runtime, rid_of(runtime, &whole)?)?;
    let mut region = Region::whole(&atlas);
    for part in regions.into_iter().rev() {
        region = region.part(part)?;
    }
    Ok(region.cut_out_of(&atlas))
}

/// What an `AtlasTexture` is a region of.
struct Atlas {
    texture: ObjectHandle,
    /// `[x, y, width, height]`, in pixels.
    region: [f32; 4],
}

impl Atlas {
    /// The atlas of `texture`, or `None` for a texture of another class.
    fn of(runtime: &Runtime, texture: &ObjectHandle) -> Result<Option<Self>> {
        if !godot_object::handle_is_class(runtime, texture, "AtlasTexture")? {
            return Ok(None);
        }
        let get_atlas = atlas_texture::GET_ATLAS.resolve(runtime)?;
        // SAFETY: `Texture2D AtlasTexture.get_Atlas()`, on one.
        let atlas = unsafe { runtime.call_on_handle_returning_handle(get_atlas, texture, &[]) }?;
        if atlas.is_null() {
            return Err(Error::Other("the AtlasTexture has no atlas".into()));
        }
        let get_region = atlas_texture::GET_REGION.resolve(runtime)?;
        // SAFETY: `Rect2 AtlasTexture.get_Region()`, on one.
        let region = unsafe { rect_call::call_on_handle(runtime, get_region, texture) }?;
        Ok(Some(Self {
            texture: atlas,
            region,
        }))
    }
}

/// The RID of the texture's pixels on the GPU.
fn rid_of(runtime: &Runtime, texture: &ObjectHandle) -> Result<u64> {
    let get_rid = texture2d::GET_RID.resolve(runtime)?;
    // SAFETY: `Rid Resource.GetRid()`, a struct of one `ulong`, which is
    // returned like the integer.
    let rid = unsafe { runtime.call_on_handle(get_rid, texture, &[]) }?;
    if rid == 0 {
        return Err(Error::Other("the texture is not on the GPU (RID 0)".into()));
    }
    Ok(rid)
}

fn read_back(runtime: &Runtime, rid: u64) -> Result<TextureRgba> {
    let (width, height, pixels) = image::extract_rgba_compound(runtime, rid)?;
    Ok(TextureRgba {
        width,
        height,
        pixels,
    })
}

fn read_back_atlas(runtime: &Runtime, rid: u64) -> Result<Arc<TextureRgba>> {
    if let Some(atlas) = atlas_cache::cache().get(rid) {
        return Ok(atlas);
    }
    // Not under the lock: the readback runs managed code.
    let atlas = Arc::new(read_back(runtime, rid)?);
    atlas_cache::cache().insert(rid, atlas.clone());
    Ok(atlas)
}

/// A rectangle of whole pixels inside an atlas.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Region {
    x: usize,
    y: usize,
    width: usize,
    height: usize,
}

impl Region {
    fn whole(atlas: &TextureRgba) -> Self {
        Self {
            x: 0,
            y: 0,
            width: atlas.width as usize,
            height: atlas.height as usize,
        }
    }

    /// The part `[x, y, width, height]` of this region, relative to it.
    /// Fractions of a pixel are dropped, and a width or height of 0 reaches to
    /// the edge. An error if any of it is outside.
    fn part(self, [x, y, width, height]: [f32; 4]) -> Result<Self> {
        let outside = || {
            Error::Other(format!(
                "the region {width}x{height} at ({x}, {y}) is not inside its {}x{} atlas",
                self.width, self.height
            ))
        };
        let along = |start: f32, length: f32, available: usize| -> Option<(usize, usize)> {
            let pixels = |value: f32| {
                (value.is_finite() && value >= 0.0 && value <= u32::MAX as f32)
                    .then_some(value as usize)
            };
            let (start, length) = (pixels(start)?, pixels(length)?);
            let rest = available.checked_sub(start)?;
            let length = if length == 0 { rest } else { length };
            (length > 0 && length <= rest).then_some((start, length))
        };
        let (x, width) = along(x, width, self.width).ok_or_else(outside)?;
        let (y, height) = along(y, height, self.height).ok_or_else(outside)?;
        Ok(Self {
            x: self.x + x,
            y: self.y + y,
            width,
            height,
        })
    }

    /// The region's pixels. It is a region of `atlas`, which has four bytes
    /// for each of its pixels.
    fn cut_out_of(self, atlas: &TextureRgba) -> TextureRgba {
        let row_bytes = self.width * 4;
        let mut pixels = Vec::with_capacity(row_bytes * self.height);
        for row in self.y..self.y + self.height {
            let start = (row * atlas.width as usize + self.x) * 4;
            pixels.extend_from_slice(&atlas.pixels[start..start + row_bytes]);
        }
        TextureRgba {
            width: self.width as u32,
            height: self.height as u32,
            pixels,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 8 x 4 pixels, the one at (x, y) being `[x, y, 0, 255]`.
    fn atlas() -> TextureRgba {
        TextureRgba {
            width: 8,
            height: 4,
            pixels: (0..4u8)
                .flat_map(|y| (0..8u8).flat_map(move |x| [x, y, 0, 255]))
                .collect(),
        }
    }

    #[test]
    fn a_region_is_cut_out_of_its_atlas() {
        let atlas = atlas();
        let region = Region::whole(&atlas).part([5.0, 1.9, 2.0, 2.0]).unwrap();
        let cut = region.cut_out_of(&atlas);
        assert_eq!((cut.width, cut.height), (2, 2));
        assert_eq!(
            cut.pixels,
            [5, 1, 0, 255, 6, 1, 0, 255, 5, 2, 0, 255, 6, 2, 0, 255]
        );
        assert_eq!(Region::whole(&atlas).cut_out_of(&atlas), atlas);
    }

    #[test]
    fn a_size_of_zero_reaches_to_the_edge() {
        let region = Region::whole(&atlas()).part([3.0, 0.0, 0.0, 2.0]).unwrap();
        assert_eq!((region.width, region.height), (5, 2));
    }

    #[test]
    fn a_region_of_a_region_is_relative_to_it() {
        let outer = Region::whole(&atlas()).part([2.0, 1.0, 4.0, 3.0]).unwrap();
        let inner = outer.part([1.0, 1.0, 3.0, 2.0]).unwrap();
        assert_eq!(
            inner,
            Region {
                x: 3,
                y: 2,
                width: 3,
                height: 2
            }
        );
        // Inside the atlas, but not inside the region.
        assert!(outer.part([1.0, 0.0, 4.0, 1.0]).is_err());
    }

    #[test]
    fn a_region_outside_the_atlas_is_an_error() {
        for region in [
            [7.0, 0.0, 2.0, 1.0],
            [0.0, 3.0, 1.0, 2.0],
            [8.0, 0.0, 0.0, 1.0],
            [-1.0, 0.0, 2.0, 2.0],
            [0.0, 0.0, 70000.0, 70000.0],
            [0.0, 0.0, f32::INFINITY, 1.0],
            [f32::NAN, 0.0, 1.0, 1.0],
            [3.0e9, 3.0e9, 3.0e9, 3.0e9],
        ] {
            assert!(Region::whole(&atlas()).part(region).is_err(), "{region:?}");
        }
    }
}
