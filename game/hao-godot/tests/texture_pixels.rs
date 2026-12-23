//! `Texture2D::read_rgba`, for textures of their own and regions of atlases,
//! with every managed method compacting the heap. One test: the runtime, the
//! bindings and the kept atlases are the process's.

mod common;

use hao_godot::{engine::image, Texture2D};
use hao_runtime::{
    Error, HandleCallArgument, HandleCallResult, HandleCallResultKind, ObjectHandle, Runtime,
};

fn texture(runtime: &Runtime, rid: u64) -> Texture2D {
    let made = common::make(runtime, "MakeTexture", &[HandleCallArgument::Integer(rid)]);
    // SAFETY: `MakeTexture` makes a `Texture2D`.
    unsafe { Texture2D::from_handle(made.into()) }
}

fn region_of(runtime: &Runtime, atlas: &ObjectHandle, region: [f32; 4]) -> Texture2D {
    let mut arguments = vec![HandleCallArgument::Handle(atlas)];
    arguments.extend(region.map(HandleCallArgument::Float32));
    let made = common::make(runtime, "MakeAtlas", &arguments);
    // SAFETY: `MakeAtlas` makes an `AtlasTexture`, which is a `Texture2D`.
    unsafe { Texture2D::from_handle(made.into()) }
}

fn readbacks(runtime: &Runtime) -> i32 {
    match common::probe(runtime, "Readbacks", &[], HandleCallResultKind::Integer) {
        HandleCallResult::Integer(count) => count as i32,
        other => panic!("{other:?}"),
    }
}

fn error_of(texture: &Texture2D) -> String {
    texture.read_rgba().unwrap_err().to_string()
}

#[test]
fn a_texture_is_read_whole_and_an_atlas_region_is_cut_out() {
    let Some(runtime) = common::start() else {
        return;
    };
    let read = texture(&runtime, 9).read_rgba().unwrap();
    assert_eq!((read.width, read.height), (8, 4));
    assert_eq!(read.pixels, common::pixels_of(9));

    let atlas = texture(&runtime, 10);
    let before = readbacks(&runtime);
    let cut = region_of(&runtime, atlas.handle(), [5.0, 1.0, 2.0, 2.0]);
    let read = cut.read_rgba().unwrap();
    assert_eq!((read.width, read.height), (2, 2));
    assert_eq!(
        read.pixels,
        [5, 1, 10, 255, 6, 1, 10, 255, 5, 2, 10, 255, 6, 2, 10, 255]
    );
    // A region of the region, from the same atlas.
    let inner = region_of(&runtime, cut.handle(), [1.0, 1.0, 0.0, 1.0]);
    assert_eq!(inner.read_rgba().unwrap().pixels, [6, 2, 10, 255]);
    assert_eq!(readbacks(&runtime) - before, 1, "the atlas is kept");
    image::clear_atlas_cache();
    cut.read_rgba().unwrap();
    assert_eq!(readbacks(&runtime) - before, 2);

    // An error, and never the pixels of the whole atlas instead.
    let outside = region_of(&runtime, atlas.handle(), [7.0, 0.0, 2.0, 1.0]);
    assert!(error_of(&outside).contains("not inside its 8x4 atlas"));
    let stuck = texture(&runtime, 200);
    assert!(error_of(&stuck).contains("format 3"));
    let region_of_stuck = region_of(&runtime, stuck.handle(), [0.0, 0.0, 1.0, 1.0]);
    assert!(error_of(&region_of_stuck).contains("format 3"));
    assert!(error_of(&texture(&runtime, 0)).contains("RID 0"));
    // SAFETY: a null handle.
    let null = unsafe { ObjectHandle::from_raw(&runtime, 0) };
    let no_atlas = region_of(&runtime, &null, [0.0, 0.0, 1.0, 1.0]);
    assert!(error_of(&no_atlas).contains("has no atlas"));

    let freed = [HandleCallArgument::Handle(cut.handle())];
    common::probe(&runtime, "Free", &freed, HandleCallResultKind::Nothing);
    match cut.read_rgba() {
        Err(Error::Managed { type_name, .. }) => assert_eq!(type_name, common::DISPOSED),
        other => panic!("a freed texture answered {other:?}"),
    }
}
