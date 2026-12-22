//! What egui's output becomes before it is handed to Unity: its triangles
//! gathered into as few meshes as their textures allow, and its font atlas
//! changes as blocks of pixels.

use crate::{Color, Vector2, Vector3};

/// The most vertices one batch holds: a mesh indexes its vertices with 16
/// bits unless told otherwise.
pub(crate) const MAX_BATCH_VERTICES: usize = 65_535;

/// The triangles of consecutive egui meshes that share a texture, as the
/// arrays a Unity mesh is built from.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct MeshBatch<Texture> {
    pub texture: Texture,
    pub vertices: Vec<Vector3>,
    pub uv: Vec<Vector2>,
    pub colors: Vec<Color>,
    pub triangles: Vec<i32>,
}

impl<Texture> MeshBatch<Texture> {
    fn new(texture: Texture) -> Self {
        Self {
            texture,
            vertices: Vec::new(),
            uv: Vec::new(),
            colors: Vec::new(),
            triangles: Vec::new(),
        }
    }

    fn push(&mut self, vertices: &[egui::epaint::Vertex], indices: impl Iterator<Item = u32>) {
        let first = self.vertices.len() as i32;
        for vertex in vertices {
            self.vertices
                .push(Vector3::new(vertex.pos.x, vertex.pos.y, 0.0));
            self.uv.push(Vector2::new(vertex.uv.x, vertex.uv.y));
            // egui's `Color32` is gamma (sRGB); a vertex colour is taken as
            // linear, so convert (otherwise the dark UI is brightened into
            // grey). Both are premultiplied.
            let linear = egui::Rgba::from(vertex.color);
            self.colors
                .push(Color::rgba(linear.r(), linear.g(), linear.b(), linear.a()));
        }
        self.triangles
            .extend(indices.map(|index| first + index as i32));
    }
}

/// Gathers `meshes` (each with the texture it is drawn with) into batches, in
/// drawing order: a new batch starts where the texture changes, and where one
/// more mesh would take a batch past [`MAX_BATCH_VERTICES`].
pub(crate) fn batch_meshes<'m, Texture: PartialEq + Copy>(
    meshes: impl IntoIterator<Item = (&'m egui::Mesh, Texture)>,
) -> Vec<MeshBatch<Texture>> {
    let mut batches: Vec<MeshBatch<Texture>> = Vec::new();
    let mut push = |texture: Texture,
                    vertices: &[egui::epaint::Vertex],
                    indices: &mut dyn Iterator<Item = u32>| {
        let fits = batches.last().is_some_and(|batch| {
            batch.texture == texture && batch.vertices.len() + vertices.len() <= MAX_BATCH_VERTICES
        });
        if !fits {
            batches.push(MeshBatch::new(texture));
        }
        batches
            .last_mut()
            .expect("a batch was just pushed if there was none")
            .push(vertices, indices);
    };
    for (mesh, texture) in meshes {
        if mesh.vertices.is_empty() || mesh.indices.is_empty() {
            continue;
        }
        if mesh.vertices.len() <= MAX_BATCH_VERTICES {
            push(texture, &mesh.vertices, &mut mesh.indices.iter().copied());
        } else {
            for part in mesh.clone().split_to_u16() {
                push(
                    texture,
                    &part.vertices,
                    &mut part.indices.iter().map(|&index| u32::from(index)),
                );
            }
        }
    }
    batches
}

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

    /// A mesh of `quads` quads, four vertices and six indices each.
    fn quads(quads: usize, texture: egui::TextureId) -> egui::Mesh {
        let mut mesh = egui::Mesh::with_texture(texture);
        for quad in 0..quads {
            let at = egui::pos2(quad as f32, 0.0);
            mesh.add_colored_rect(
                egui::Rect::from_min_size(at, egui::vec2(1.0, 1.0)),
                egui::Color32::WHITE,
            );
        }
        mesh
    }

    #[test]
    fn meshes_sharing_a_texture_become_one_batch() {
        let (first, second) = (quads(2, Default::default()), quads(1, Default::default()));
        let batches = batch_meshes([(&first, 'a'), (&second, 'a')]);
        assert_eq!(batches.len(), 1);
        let batch = &batches[0];
        assert_eq!(batch.vertices.len(), 12);
        assert_eq!(
            (batch.uv.len(), batch.colors.len(), batch.triangles.len()),
            (12, 12, 18)
        );
        // The second mesh's indices follow the first's eight vertices.
        let expected: Vec<i32> = second.indices.iter().map(|&i| i as i32 + 8).collect();
        assert_eq!(batch.triangles[12..], expected);
        assert_eq!(batch.vertices[8], Vector3::new(0.0, 0.0, 0.0));
        assert_eq!(batch.colors[0], Color::rgba(1.0, 1.0, 1.0, 1.0));
    }

    #[test]
    fn a_change_of_texture_starts_a_batch_and_keeps_the_order() {
        let mesh = quads(1, Default::default());
        let empty = egui::Mesh::default();
        let batches = batch_meshes([(&mesh, 'a'), (&empty, 'c'), (&mesh, 'b'), (&mesh, 'a')]);
        let textures: Vec<char> = batches.iter().map(|batch| batch.texture).collect();
        assert_eq!(textures, ['a', 'b', 'a']);
        assert!(batches
            .iter()
            .all(|batch| batch.triangles
                == mesh.indices.iter().map(|&i| i as i32).collect::<Vec<_>>()));
    }

    #[test]
    fn no_batch_outgrows_sixteen_bit_indices() {
        let most = quads(MAX_BATCH_VERTICES / 4, Default::default());
        let one_more = quads(1, Default::default());
        let batches = batch_meshes([(&most, 'a'), (&one_more, 'a')]);
        assert_eq!(batches.len(), 2);
        assert_eq!(batches[1].triangles, [0, 1, 2, 2, 1, 3]);

        let too_many = quads(MAX_BATCH_VERTICES / 4 + 10, Default::default());
        let batches = batch_meshes([(&too_many, 'a')]);
        assert!(batches.len() > 1);
        let triangles: usize = batches.iter().map(|batch| batch.triangles.len()).sum();
        assert_eq!(triangles, too_many.indices.len());
        for batch in &batches {
            assert!(batch.vertices.len() <= MAX_BATCH_VERTICES);
            assert!(batch
                .triangles
                .iter()
                .all(|&index| (index as usize) < batch.vertices.len()));
        }
    }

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
