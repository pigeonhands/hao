//! Preserve-mode writer tests: `WriterOptions::preserve()` keeps every token
//! across a round-trip, and falls back cleanly when it can't.
//!
//! Note (empirical): hao's *plain* rebuild already preserves def/ref tokens for
//! almost every well-formed assembly, because it walks types depth-first — which
//! matches how compilers lay out the TypeDef table. Preserve mode only changes
//! the output for assemblies whose on-disk table order differs from that walk
//! (e.g. nested types not laid out depth-first); [`preserve_fixes_a_token_shift`]
//! anchors on two framework assemblies laid out that way, so the guarantee is
//! tested where it actually bites.

use hao::dotnet::md::metadata_header::MetadataHeader;
use hao::dotnet::{MetadataEdit, WriterHook, WriterOptions};
use hao::error::Result;
use hao::io::PEImage;
use hao::prelude::well_known::SystemType;
use hao::prelude::*;
use hao::Module;
use hao_roundtrip::{corpus, difficult};

/// `(rid, label)` pairs — a sorted token fingerprint of one metadata table.
type Tokens = Vec<(u32, String)>;

/// `(rid, label)` for every type, sorted — a token fingerprint of the TypeDef
/// table.
fn type_tokens(module: &Module) -> Tokens {
    let mut tokens: Vec<(u32, String)> = module
        .all_types()
        .iter()
        .map(|t| (t.rid(), t.get().full_name()))
        .collect();
    tokens.sort();
    tokens
}

/// `(rid, label)` for every method, sorted — a token fingerprint of the MethodDef
/// table (labelled by declaring type so overloads stay legible).
fn method_tokens(module: &Module) -> Tokens {
    let mut tokens = Vec::new();
    for ty in module.all_types() {
        let ty = ty.get();
        let owner = ty.full_name();
        for m in &ty.methods {
            tokens.push((m.rid(), format!("{owner}::{}", m.get().name)));
        }
    }
    tokens.sort();
    tokens
}

fn tokens(module: &Module) -> (Tokens, Tokens) {
    (type_tokens(module), method_tokens(module))
}

fn smallest_framework(n: usize) -> Vec<std::path::PathBuf> {
    let mut paths = corpus::framework_assemblies();
    paths.sort_by_key(|p| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0));
    paths.truncate(n);
    paths
}

/// The preserve-mode invariant holds broadly: reading an assembly and writing it
/// back with `preserve()` never changes a type or method token.
#[test]
fn preserve_keeps_tokens_stable() {
    let sample = smallest_framework(15);
    if sample.is_empty() {
        eprintln!("no shared framework installed; skipping");
        return;
    }
    let mut checked = 0;
    for path in &sample {
        let Ok(original) = Module::from_bytes(&std::fs::read(path).unwrap()) else {
            continue;
        };
        let before = tokens(&original);
        let written = original
            .write_with_options(WriterOptions::default().preserve())
            .unwrap();
        let reloaded = Module::from_bytes(&written).unwrap();
        assert_eq!(
            tokens(&reloaded),
            before,
            "preserve changed a token for {}",
            path.display()
        );
        checked += 1;
    }
    assert!(checked > 0, "nothing checked");
    eprintln!("preserve: {checked} assemblies kept every token");
}

/// The non-vacuous case: on an assembly whose table order differs from hao's
/// walk, a plain rebuild *shifts* tokens while `preserve()` keeps them. These two
/// framework assemblies are laid out that way; the test is skipped only if the
/// framework (or these assemblies) is absent.
#[test]
fn preserve_fixes_a_token_shift() {
    let paths = corpus::framework_assemblies();
    if paths.is_empty() {
        eprintln!("no shared framework installed; skipping");
        return;
    }
    // Assemblies observed to lay nested types out non-depth-first, so hao's
    // rebuild reorders them.
    let divergent = [
        "System.Runtime.InteropServices.JavaScript.dll",
        "System.Security.AccessControl.dll",
    ];

    let mut proven = 0;
    for name in divergent {
        let Some(path) = paths.iter().find(|p| p.ends_with(name)) else {
            continue;
        };
        let original = Module::from_bytes(&std::fs::read(path).unwrap()).unwrap();
        let before = tokens(&original);

        let rebuilt = Module::from_bytes(&original.write().unwrap()).unwrap();
        let preserved = Module::from_bytes(
            &original
                .write_with_options(WriterOptions::default().preserve())
                .unwrap(),
        )
        .unwrap();

        assert_ne!(
            tokens(&rebuilt),
            before,
            "{name}: expected a plain rebuild to shift tokens (test would be vacuous)"
        );
        assert_eq!(
            tokens(&preserved),
            before,
            "{name}: preserve must keep every token the rebuild shifted"
        );
        proven += 1;
    }

    if proven == 0 {
        eprintln!("none of the known divergent assemblies are installed; skipping");
    } else {
        eprintln!("preserve: fixed the rebuild token shift on {proven} assemblies");
    }
}

/// A model edited so RIDs can't be preserved (a type added with no RID) still
/// writes a valid module through the transparent fallback to a full rebuild.
#[test]
fn preserve_falls_back_when_not_preservable() {
    let mut module = Module::new("Fallback", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let object = module.corlib_type(SystemType::Object).unwrap();
    module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "NS",
        "Added",
        Some(object),
    ));

    let bytes = module
        .write_with_options(WriterOptions::default().preserve())
        .expect("preserve() must fall back, not fail, on a non-preservable model");
    let reloaded = Module::from_bytes(&bytes).unwrap();
    assert!(
        reloaded.find_type_by_full_name("NS.Added").is_some(),
        "fallback rebuild lost the added type"
    );
}

/// A [`WriterHook`] that appends one extra metadata stream mid-build.
struct AppendStream {
    name: String,
    payload: Vec<u8>,
}
impl WriterHook for AppendStream {
    fn on_metadata(&mut self, md: &mut MetadataEdit) -> Result<()> {
        md.append_stream(&self.name, self.payload.clone());
        Ok(())
    }
}

/// Returns the raw bytes of the metadata stream named `name` in `image_bytes`,
/// read straight from the stream directory (so it sees streams hao doesn't
/// model and would drop on load).
fn stream_bytes(image_bytes: &[u8], name: &str) -> Option<Vec<u8>> {
    let image = PEImage::load_bytes(image_bytes).unwrap();
    let cor20 = image.read_clr_rt_header().unwrap();
    let md_rva = cor20.metadata.virtual_address;
    let header =
        MetadataHeader::from_reader(&mut image.create_reader(md_rva, None).unwrap()).ok()?;
    let sh = header.streams.iter().find(|s| s.name == name)?;
    let mut reader = image
        .create_reader(md_rva + sh.offset, Some(sh.stream_size as usize))
        .unwrap();
    Some(reader.read_slice(sh.stream_size as usize).unwrap().to_vec())
}

/// A stream hao doesn't model (here a synthetic `#Test`) is dropped by a plain
/// write but carried through verbatim by `preserve()`.
#[test]
fn preserve_carries_unknown_streams() {
    // 24 bytes (4-aligned, so the metadata writer adds no stream padding) with
    // non-text bytes, to prove the copy is byte-faithful rather than string-aware.
    let payload = b"opaque-obfuscator!!!\x00\x01\x02\xff".to_vec();
    assert_eq!(payload.len() % 4, 0);

    // An on-disk module that carries a `#Test` stream the reader doesn't model.
    let mut hook = AppendStream {
        name: "#Test".to_owned(),
        payload: payload.clone(),
    };
    let original = difficult::base_module()
        .write_with_options(WriterOptions::default().with_hook(&mut hook))
        .unwrap();
    assert_eq!(
        stream_bytes(&original, "#Test").as_deref(),
        Some(payload.as_slice()),
        "fixture should carry the #Test stream on disk"
    );

    // Loading drops the unmodelled stream from the model.
    let module = Module::from_bytes(&original).unwrap();

    // Baseline: a plain rewrite drops it.
    let plain = module.write().unwrap();
    assert_eq!(
        stream_bytes(&plain, "#Test"),
        None,
        "a plain write should not carry an unmodelled stream"
    );

    // preserve(): carries it through, byte-identical.
    let preserved = module
        .write_with_options(WriterOptions::default().preserve())
        .unwrap();
    assert_eq!(
        stream_bytes(&preserved, "#Test").as_deref(),
        Some(payload.as_slice()),
        "preserve() must carry the unmodelled stream through unchanged"
    );
}
