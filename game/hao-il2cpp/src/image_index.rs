//! Which image a type belongs to and which code module an image has, worked
//! out once when a [`Game`](crate::Game) is built.

use std::{collections::HashMap, ops::Range};

use crate::{binary::Binary, metadata::Metadata};

/// Lookups from a type definition to its image, and from an image to its
/// code generation module.
#[derive(Debug, Default)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), facet(opaque))]
pub(crate) struct ImageIndex {
    /// For each type definition, the index of the first image whose type
    /// range holds it.
    image_of_type: Vec<Option<u32>>,
    /// For each image, the index of the first code module with its name.
    module_of_image: Vec<Option<u32>>,
}

impl ImageIndex {
    pub(crate) fn of_game(metadata: &Metadata, binary: &Binary) -> Self {
        let type_ranges: Vec<_> = metadata
            .images
            .iter()
            .map(|image| metadata.image_types(image))
            .collect();
        let image_names: Vec<_> = metadata
            .images
            .iter()
            .map(|image| metadata.image_name(image))
            .collect();
        let module_names: Vec<_> = binary
            .code_registration
            .iter()
            .flat_map(|code| &code.modules)
            .map(|module| module.name.as_str())
            .collect();
        Self::new(
            metadata.type_definitions.len(),
            &type_ranges,
            &image_names,
            &module_names,
        )
    }

    /// `type_ranges` and `image_names` have one entry per image, in image
    /// order; `module_names` one per code module, in module order.
    pub(crate) fn new(
        type_definition_count: usize,
        type_ranges: &[Range<i32>],
        image_names: &[&str],
        module_names: &[&str],
    ) -> Self {
        let mut image_of_type = vec![None; type_definition_count];
        for (image, range) in type_ranges.iter().enumerate() {
            let start = range.start.max(0) as usize;
            let end = (range.end.max(0) as usize).min(type_definition_count);
            for slot in image_of_type.get_mut(start..end).into_iter().flatten() {
                slot.get_or_insert(image as u32);
            }
        }
        let mut module_by_name = HashMap::new();
        for (module, name) in module_names.iter().enumerate() {
            module_by_name.entry(*name).or_insert(module as u32);
        }
        let module_of_image = image_names
            .iter()
            .map(|name| module_by_name.get(name).copied())
            .collect();
        Self {
            image_of_type,
            module_of_image,
        }
    }

    /// The index of the image a type definition belongs to.
    pub(crate) fn image_of_type(&self, type_definition: i32) -> Option<usize> {
        let slot = self
            .image_of_type
            .get(usize::try_from(type_definition).ok()?)?;
        slot.map(|image| image as usize)
    }

    /// The index of an image's code generation module.
    pub(crate) fn module_of_image(&self, image: usize) -> Option<usize> {
        let slot = self.module_of_image.get(image)?;
        slot.map(|module| module as usize)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_type_maps_to_the_first_image_holding_it() {
        // The second image overlaps the first, and the third runs past the table.
        let index = ImageIndex::new(6, &[0..3, 2..4, 5..9], &["a", "b", "c"], &[]);
        let images: Vec<_> = (-1..7).map(|ty| index.image_of_type(ty)).collect();
        assert_eq!(
            images,
            [
                None,
                Some(0),
                Some(0),
                Some(0),
                Some(1),
                None,
                Some(2),
                None
            ]
        );
    }

    #[test]
    fn an_image_maps_to_the_first_module_with_its_name() {
        let index = ImageIndex::new(
            0,
            &[0..0, 0..0, 0..0],
            &["b", "missing", "a"],
            &["a", "b", "a"],
        );
        assert_eq!(index.module_of_image(0), Some(1));
        assert_eq!(index.module_of_image(1), None);
        assert_eq!(index.module_of_image(2), Some(0));
        assert_eq!(index.module_of_image(3), None);
    }

    #[test]
    fn a_range_with_a_negative_bound_holds_only_real_types() {
        let backwards = Range { start: 1, end: -1 };
        let index = ImageIndex::new(2, &[-3..1, backwards], &["a", "b"], &[]);
        assert_eq!(index.image_of_type(0), Some(0));
        assert_eq!(index.image_of_type(1), None);
    }
}
