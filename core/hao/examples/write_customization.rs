//! Customizes the write path: a [`WriterHook`] that inspects — and annotates —
//! the final serialized PE bytes, driven through [`WriterOptions`].
//!
//! The bytes after the last PE section are ignored by the CLR loader, so a hook
//! can safely append a trailer (a build stamp, a checksum, a tamper-detection
//! marker, ...). This example appends a short marker and reports the image size.
//!
//! Strong-name signing rides the same [`WriterOptions`] via
//! `WriterOptions::with_signing_key` (behind the `signing` feature); see the
//! `#[cfg(feature = "signing")]` note at the end.
//!
//! Run with:
//!
//! ```sh
//! cargo run -p hao --example write_customization
//! ```

use hao::dotnet::{WriterHook, WriterOptions};
use hao::prelude::{well_known::SystemType, *};

/// A hook that appends a fixed trailer to the image and records the size it saw.
struct TrailerHook {
    marker: &'static [u8],
    image_len: usize,
}

impl WriterHook for TrailerHook {
    fn on_image_bytes(&mut self, bytes: &mut Vec<u8>) -> hao::error::Result<()> {
        // Inspect: remember how big the real image was before we touch it.
        self.image_len = bytes.len();
        // Annotate: append a marker past the last section (loader-ignored).
        bytes.extend_from_slice(self.marker);
        Ok(())
    }
}

fn main() -> hao::error::Result<()> {
    // A tiny module to write (see `build_from_scratch` for the details).
    let mut module = Module::new("Demo", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let object = module.corlib_type(SystemType::Object)?;
    let ty = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
        "Demo",
        "Util",
        Some(object),
    ));
    let m = ty.add_method(Method::new(
        MethodFlags::Public | MethodFlags::Static,
        "Nop",
        MethodSig::new_static(TypeSig::VOID, vec![]),
    ));
    m.get_mut().body = Some(Emitter::build(|e| {
        e.ret();
    }));

    // Write through a custom hook. `WriterOptions::default()` reproduces the
    // plain `Module::write` behavior, so every customization is opt-in.
    let mut hook = TrailerHook {
        marker: b"hao-example-trailer",
        image_len: 0,
    };
    let bytes = module.write_with_options(WriterOptions::default().with_hook(&mut hook))?;

    println!("image before trailer: {} bytes", hook.image_len);
    println!("image after trailer:  {} bytes", bytes.len());
    assert_eq!(bytes.len(), hook.image_len + hook.marker.len());
    assert!(bytes.ends_with(b"hao-example-trailer"));

    // The trailer is past the last section, so the assembly still loads.
    assert!(Module::from_bytes(&bytes)?
        .find_method("Demo.Util", "Nop")
        .is_some());
    println!("verified: annotated image still loads");

    // Strong-name signing uses the same options object. It needs the `signing`
    // feature (and a real SNK key blob), so it is only compiled in when enabled:
    //
    //     use hao::dotnet::SnkKey;
    //     let key = SnkKey::from_snk(&snk_blob)?;
    //     let signed = module.write_with_options(
    //         WriterOptions::default().with_signing_key(key),
    //     )?;
    //
    // A full key pair signs for real; a public-only key delay-signs.
    #[cfg(feature = "signing")]
    println!("(the `signing` feature is enabled: with_signing_key is available)");

    Ok(())
}
