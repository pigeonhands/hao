#![cfg(target_arch = "x86_64")]

//! Reading a texture inside a hook on compiled code, where the thread is in
//! cooperative mode and nothing can be looked up. Its own test binary: the
//! pump is process-global.

mod common;

use std::sync::Mutex;

use hao_godot::{engine::image, lifecycle, Texture2D, TextureRgba};
use hao_runtime::{gc_mode, HandleCallArgument};

#[test]
fn a_texture_is_read_inside_a_hook_once_the_readback_was_prepared() {
    static READ: Mutex<Vec<hao_runtime::Result<TextureRgba>>> = Mutex::new(Vec::new());

    let Some(runtime) = common::start() else {
        return;
    };
    let texture = common::make(&runtime, "MakeTexture", &[HandleCallArgument::Integer(9)]);
    let region: Vec<_> = std::iter::once(HandleCallArgument::Handle(&texture))
        .chain([5.0, 1.0, 1.0, 1.0].map(HandleCallArgument::Float32))
        .collect();
    let region = common::make(&runtime, "MakeAtlas", &region);
    // SAFETY: both are textures.
    let textures = [texture, region].map(|made| unsafe { Texture2D::from_handle(made.into()) });

    image::warm_texture_readback(&runtime).unwrap();
    lifecycle::on_process(move || {
        assert!(gc_mode::is_cooperative(), "this test shows nothing");
        let mut read = READ.lock().unwrap();
        read.extend(textures.iter().map(Texture2D::read_rgba));
    });
    let frame = runtime
        .method_pointer("GodotSharp", "Godot.Probe", "Frame")
        .unwrap() as usize;
    lifecycle::start_pump(frame).unwrap();
    // SAFETY: `static long Frame(long)`.
    assert_eq!(unsafe { runtime.invoke(frame, &[3]) }.unwrap(), 12);

    let read = READ.lock().unwrap();
    let [Ok(whole), Ok(region)] = &read[..] else {
        panic!("{read:?}");
    };
    assert_eq!(whole.pixels, common::pixels_of(9));
    assert_eq!(region.pixels, [5, 1, 9, 255]);
}
