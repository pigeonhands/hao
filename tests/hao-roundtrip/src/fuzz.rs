//! Fuzzing the metadata reader with valid PE framing.
//!
//! Feeding random bytes straight to [`Module::from_bytes`](hao::Module::from_bytes)
//! is dominated by the PE/CLR-header layer: almost nothing reaches the metadata
//! tables, heaps, signatures, or method bodies. To exercise those, build a valid
//! template assembly once, then splice fuzzer-controlled bytes over its metadata
//! region and parse that — the PE stays well-formed while the fuzzer drives the
//! `#~`/`#Strings`/`#US`/`#Blob`/`#GUID` streams and everything read out of them.

use std::sync::OnceLock;

use hao::prelude::{well_known::SystemType, *};
use hao::Module;

/// A valid PE whose metadata region we overwrite, plus that region's bounds.
struct Template {
    bytes: Vec<u8>,
    md_offset: usize,
    md_size: usize,
}

/// Build a complete assembly with enough content that every metadata heap
/// (`#~`, `#Strings`, `#US`, `#Blob`, `#GUID`) is populated and the metadata
/// region is several KB — a realistic window for the fuzzer to mutate, rather
/// than a few hundred bytes that would truncate most inputs.
fn build_template() -> Template {
    let mut module = Module::new("FuzzSeed", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let object = module.corlib_type(SystemType::Object).unwrap();
    for n in 0..80 {
        let ty = module.add_type(TypeDef::new(
            TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
            "Fuzz.Seed",
            format!("Type{n}"),
            Some(object.clone()),
        ));
        // Varied signatures and bodies so #Blob and the method-body region grow.
        let body = Emitter::build(|e| {
            e.ldstr(format!("seed-string-{n}"));
            e.pop();
            e.ldc_i4(n);
            e.pop();
            e.ret();
        });
        ty.add_method(
            Method::public_static(
                format!("Run{n}"),
                MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32, TypeSig::STRING]),
            )
            .with_body(body),
        );
    }

    let bytes = module.write().expect("write template module");
    let md = hao::dotnet::Metadata::parse(&bytes).expect("parse template metadata");
    let md_size = md.cor20_header.metadata.size as usize;
    // The metadata root starts with the "BSJB" magic; its file offset is where
    // the cor20 MetaData directory points.
    let md_offset = bytes
        .windows(4)
        .position(|w| w == b"BSJB")
        .expect("template has a metadata root");
    Template {
        bytes,
        md_offset,
        md_size,
    }
}

fn template() -> &'static Template {
    static TEMPLATE: OnceLock<Template> = OnceLock::new();
    TEMPLATE.get_or_init(build_template)
}

/// Produce a valid PE image whose metadata region is `data` (truncated or
/// zero-padded to the template's metadata size).
pub fn metadata_image(data: &[u8]) -> Vec<u8> {
    let template = template();
    let mut image = template.bytes.clone();
    let window = &mut image[template.md_offset..template.md_offset + template.md_size];
    let n = data.len().min(window.len());
    window[..n].copy_from_slice(&data[..n]);
    for byte in &mut window[n..] {
        *byte = 0;
    }
    image
}

/// Parse an assembly whose metadata is `data`. The reader must return, not panic.
/// This drives the table/heap/signature/method-body readers with fuzzer bytes.
pub fn metadata(data: &[u8]) {
    let _ = Module::from_bytes(&metadata_image(data));
}

/// The template's own valid metadata bytes — a realistic starting point for
/// mutation that keeps enough structure to reach the deeper readers.
pub fn template_metadata() -> Vec<u8> {
    let template = template();
    template.bytes[template.md_offset..template.md_offset + template.md_size].to_vec()
}
