//! Reading an image's pixels while the collector moves the image. Its own test
//! binary: the bindings resolve against whichever `GodotSharp` loads first.

mod common;

use hao_godot::engine::image;

#[test]
fn an_image_that_moves_between_the_steps_is_read_whole() {
    let Some(runtime) = common::start() else {
        return;
    };
    for rid in 1..=20u8 {
        assert_eq!(
            image::extract_rgba_compound(&runtime, u64::from(rid)).unwrap(),
            (8, 4, common::pixels_of(rid)),
            "texture {rid}"
        );
    }
    // Mipmaps follow the image itself.
    let (width, height, pixels) = image::extract_rgba_compound(&runtime, 201).unwrap();
    assert_eq!((width, height), (8, 4));
    assert_eq!(pixels, common::pixels_of(201));

    let null = image::extract_rgba_compound(&runtime, 0).unwrap_err();
    assert!(null.to_string().contains("null"), "{null}");
    // An image Godot can't convert keeps its format: its bytes are not RGBA8.
    let stuck = image::extract_rgba_compound(&runtime, 200).unwrap_err();
    assert!(stuck.to_string().contains("format 3"), "{stuck}");
}
