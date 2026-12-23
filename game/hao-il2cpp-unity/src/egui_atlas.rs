//! egui's font atlas changes as the blocks of pixels Unity is given.

use crate::Color;

/// The pixels of an atlas change as RGBA bytes, a row at a time.
pub(crate) fn delta_rgba(delta: &egui::epaint::ImageDelta) -> Vec<u8> {
    match &delta.image {
        egui::epaint::ImageData::Color(image) => {
            image.pixels().iter().flat_map(|p| p.to_array()).collect()
        }
    }
}

/// Copies a `size` block of RGBA `pixels` into `atlas` (RGBA, `atlas_width`
/// pixels wide) at `position`. `false`, with nothing copied, when the block
/// doesn't lie within the atlas.
pub(crate) fn patch_atlas(
    atlas: &mut [u8],
    atlas_width: usize,
    position: [usize; 2],
    size: [usize; 2],
    pixels: &[u8],
) -> bool {
    let ([x, y], [width, height]) = (position, size);
    let atlas_height = if atlas_width == 0 {
        0
    } else {
        atlas.len() / (atlas_width * 4)
    };
    if x + width > atlas_width || y + height > atlas_height || pixels.len() != width * height * 4 {
        return false;
    }
    for row in 0..height {
        let to = ((y + row) * atlas_width + x) * 4;
        let from = row * width * 4;
        atlas[to..to + width * 4].copy_from_slice(&pixels[from..from + width * 4]);
    }
    true
}

/// RGBA bytes as the colours `Texture2D.SetPixels` takes, which it stores
/// back as the same bytes.
pub(crate) fn rgba_to_colors(pixels: &[u8]) -> Vec<Color> {
    let (pixels, _) = pixels.as_chunks::<4>();
    pixels
        .iter()
        .map(|&[r, g, b, a]| {
            Color::rgba(
                f32::from(r) / 255.0,
                f32::from(g) / 255.0,
                f32::from(b) / 255.0,
                f32::from(a) / 255.0,
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_atlas_block_is_patched_in_place() {
        // A 4x3 atlas of zeroes, and a 2x2 block of 9s at (1, 1).
        let mut atlas = vec![0u8; 4 * 3 * 4];
        assert!(patch_atlas(&mut atlas, 4, [1, 1], [2, 2], &[9; 16]));
        let row = |y: usize| -> Vec<u8> { (0..4).map(|x| atlas[(y * 4 + x) * 4]).collect() };
        assert_eq!(row(0), [0, 0, 0, 0]);
        assert_eq!(row(1), [0, 9, 9, 0]);
        assert_eq!(row(2), [0, 9, 9, 0]);

        // A block that doesn't fit changes nothing.
        let before = atlas.clone();
        assert!(!patch_atlas(&mut atlas, 4, [3, 1], [2, 2], &[7; 16]));
        assert!(!patch_atlas(&mut atlas, 4, [1, 2], [2, 2], &[7; 16]));
        assert!(!patch_atlas(&mut atlas, 4, [0, 0], [2, 2], &[7; 12]));
        assert_eq!(atlas, before);
    }

    #[test]
    fn colours_round_trip_to_the_same_bytes() {
        let bytes: Vec<u8> = (0..=255).collect();
        let colors = rgba_to_colors(&bytes);
        assert_eq!(colors.len(), 64);
        let back: Vec<u8> = colors
            .iter()
            .flat_map(|c| [c.r, c.g, c.b, c.a])
            .map(|channel| (channel * 255.0).round() as u8)
            .collect();
        assert_eq!(back, bytes);
    }
}
