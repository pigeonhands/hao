//! Deliberately difficult modules, built entirely in code with hao's own
//! writer so the tests carry no committed binaries.
//!
//! Each generator starts from [`base_module`] and applies one metadata trick a
//! real obfuscator (or a hostile hand-crafted assembly) would use to confuse a
//! parser: duplicate heap streams, decoy/unknown streams, unsorted tables,
//! duplicate rows, un-deduplicated heap entries, a forged `NestedClass` cycle.
//! The round-trip test asserts two things per module:
//!
//! * the trick is actually present in the bytes (so the test isn't vacuous), and
//! * hao reads the module back without panicking and recovers the same semantic
//!   [`signature`](crate::signature) as the untricked base — the structural
//!   trick is cosmetic to a correct reader.
//!
//! Write *idempotence* is deliberately not asserted here: the tricks live in a
//! one-shot [`WriterHook`], so hao's plain re-write canonicalises them away.

use hao::dotnet::{MetadataEdit, MetadataTable, WriterHook, WriterOptions};
use hao::error::Result;
use hao::prelude::well_known::SystemType;
use hao::prelude::*;

/// A [`WriterHook`] built from a closure, so each trick is a short expression.
struct EditHook<F>(F);

impl<F: FnMut(&mut MetadataEdit) -> Result<()>> WriterHook for EditHook<F> {
    fn on_metadata(&mut self, md: &mut MetadataEdit) -> Result<()> {
        (self.0)(md)
    }
}

/// A rich-enough module that every heap (`#Strings`, `#US`, `#GUID`, `#Blob`)
/// and the sort-dependent tables (CustomAttribute, NestedClass) carry rows.
pub fn base_module() -> Module {
    let mut module = Module::new("Difficult", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let object = module.corlib_type(SystemType::Object).unwrap();
    let serializable = module
        .corlib_attribute(("System", "SerializableAttribute"))
        .unwrap();

    for i in 0..4 {
        let ty = module.add_type(TypeDef::new(
            TypeAttributes::Public,
            "NS",
            format!("T{i}"),
            Some(object.clone()),
        ));
        ty.get_mut()
            .add_attribute(CustomAttribute::without_arguments(serializable.clone()));
        let body = Emitter::build(|e| {
            e.ldstr(format!("string-{i}"));
            e.pop();
            e.ret();
        });
        ty.add_method(
            Method::public_static(
                format!("M{i}"),
                MethodSig::new_static(TypeSig::VOID, vec![]),
            )
            .with_body(body),
        );
        ty.add_nested_type(TypeDef::new(
            TypeAttributes::NestedPublic,
            "",
            format!("Inner{i}"),
            Some(object.clone()),
        ));
    }
    module
}

/// The base module written with no tricks — the canonical output to diff against.
pub fn plain_bytes() -> Vec<u8> {
    base_module().write().expect("write base module")
}

/// Writes `base_module()` with `hook` applied during metadata assembly.
fn write_with(mut hook: impl WriterHook) -> Vec<u8> {
    base_module()
        .write_with_options(WriterOptions::default().with_hook(&mut hook))
        .expect("write difficult module")
}

/// One difficult module: a label and the bytes.
pub struct Variant {
    pub name: &'static str,
    pub bytes: Vec<u8>,
}

/// Every hook-based difficult module. Each preserves the base module's
/// semantics, so the round-trip test compares all of them against one base.
pub fn hook_variants() -> Vec<Variant> {
    // A shadow heap: a differing decoy under a real heap name, emitted *before*
    // the genuine heap. The runtime (and hao) bind the last stream of a name, so
    // a correct reader uses the real heap and the round-trip stays equivalent;
    // only a first-wins reader would bind the decoy and read garbage. Placing
    // the decoy first is also what keeps the image runtime-legal.
    let dup_stream = |name: &'static str, content: Vec<u8>| Variant {
        name,
        bytes: write_with(EditHook(move |md: &mut MetadataEdit| {
            md.prepend_stream(name, content.clone());
            Ok(())
        })),
    };
    // Flips the interior bytes of a heap copy so the decoy differs from the real
    // heap (the leading empty entry at index 0 is kept), making the shadow a
    // genuine direction test rather than a byte-identical duplicate.
    let perturbed = |bytes: &[u8]| -> Vec<u8> {
        bytes
            .iter()
            .enumerate()
            .map(|(i, &b)| if i == 0 { b } else { b ^ 0x7F })
            .collect()
    };

    vec![
        // Unsorted sort-dependent tables with SORTED advertised as 0.
        Variant {
            name: "unsorted_tables",
            bytes: base_module()
                .write_with_options(WriterOptions::default().with_unsorted_tables())
                .unwrap(),
        },
        // A decoy stream the CLR ignores.
        Variant {
            name: "decoy_stream",
            bytes: base_module()
                .write_with_options(WriterOptions::default().with_decoy_stream())
                .unwrap(),
        },
        // An extra unknown-named stream.
        Variant {
            name: "unknown_stream",
            bytes: write_with(EditHook(|md: &mut MetadataEdit| {
                md.append_stream("#Junk", vec![0xAA; 32]);
                Ok(())
            })),
        },
        // Shadowed heap streams (a differing decoy before the real heap, like a
        // last-wins obfuscator's duplicate *Stream): a first-wins reader binds
        // the decoy, a correct last-wins reader binds the genuine heap.
        Variant {
            name: "double_blob_stream",
            bytes: write_with(EditHook(move |md: &mut MetadataEdit| {
                let decoy = perturbed(md.blob_bytes());
                md.prepend_stream("#Blob", decoy);
                Ok(())
            })),
        },
        Variant {
            name: "double_strings_stream",
            bytes: write_with(EditHook(move |md: &mut MetadataEdit| {
                let decoy = perturbed(md.strings_bytes());
                md.prepend_stream("#Strings", decoy);
                Ok(())
            })),
        },
        // #US / #GUID have no byte getter; a differing same-named decoy still
        // tests that hao binds the heap to the last stream of that name.
        dup_stream("#US", vec![0x00, 0x7F, 0x7F]),
        dup_stream("#GUID", vec![0xFF; 16]),
        // Duplicate decoy rows in reference tables (semantics-neutral).
        Variant {
            name: "duplicate_typeref_row",
            bytes: write_with(EditHook(|md: &mut MetadataEdit| {
                md.duplicate_last_row(MetadataTable::TypeRef);
                Ok(())
            })),
        },
        Variant {
            name: "duplicate_memberref_row",
            bytes: write_with(EditHook(|md: &mut MetadataEdit| {
                md.duplicate_last_row(MetadataTable::MemberRef);
                Ok(())
            })),
        },
        // Un-deduplicated heap entries (a real entry stored even though identical
        // bytes already exist elsewhere in the heap).
        Variant {
            name: "blob_no_dedup",
            bytes: write_with(EditHook(|md: &mut MetadataEdit| {
                let existing = md.blob_bytes().get(1..3).unwrap_or(&[0x01]).to_vec();
                md.add_blob_no_dedup(&existing)?;
                Ok(())
            })),
        },
        Variant {
            name: "string_no_dedup",
            bytes: write_with(EditHook(|md: &mut MetadataEdit| {
                md.add_string_no_dedup("string-0")?;
                Ok(())
            })),
        },
    ]
}

/// A module whose `NestedClass` table encodes a cycle: type A nested in B and B
/// nested in A. Built directly (no hook) by forging the nested-type links before
/// writing. Walking it must terminate — see the round-trip test.
pub fn nested_class_cycle() -> (Vec<u8>, Module) {
    let mut module = base_module();
    let object = module.corlib_type(SystemType::Object).unwrap();
    let a = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "Cyc",
        "A",
        Some(object.clone()),
    ));
    let b = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "Cyc",
        "B",
        Some(object.clone()),
    ));
    // Forge both directions: the forward nested list and the weak back-pointer,
    // so the writer emits a genuine NestedClass cycle.
    a.get_mut().nested_types.push(b.clone());
    b.get_mut().nested_types.push(a.clone());
    b.get_mut().declaring_type = a.downgrade();
    a.get_mut().declaring_type = b.downgrade();

    let bytes = module.write().expect("write cyclic module");
    (bytes, module)
}

/// Returns a copy of `image` with the metadata stream named `name` renamed to
/// an equal-length unrecognised name, so a correct reader stops seeing it — the
/// heap looks *absent* without moving any bytes (the renamed record keeps its
/// length, and every stream's data offset is relative to the metadata root, so
/// nothing downstream shifts). Panics if no such stream is present.
///
/// Used to exercise missing-heap tolerance: hao's writer always emits the five
/// heaps, so the only way to test an absent one is to hide it after the fact.
pub fn hide_stream(image: &[u8], name: &str) -> Vec<u8> {
    let mut out = image.to_vec();
    let root = out
        .windows(4)
        .position(|w| w == b"BSJB")
        .expect("metadata root signature");
    let u32_at = |b: &[u8], o: usize| u32::from_le_bytes(b[o..o + 4].try_into().unwrap());
    let u16_at = |b: &[u8], o: usize| u16::from_le_bytes(b[o..o + 2].try_into().unwrap());

    let version_len = u32_at(&out, root + 12) as usize;
    let mut o = root + 16 + version_len + 2;
    let count = u16_at(&out, o);
    o += 2;

    for _ in 0..count {
        o += 8; // offset + size
        let name_start = o;
        while out[o] != 0 {
            o += 1;
        }
        if &out[name_start..o] == name.as_bytes() {
            // Flip the leading '#' so the reader treats it as an unknown stream.
            out[name_start] = b'Z';
            return out;
        }
        o += 1;
        while !(o - name_start).is_multiple_of(4) {
            o += 1;
        }
    }
    panic!("stream {name} not found in image");
}

/// Returns a copy of `image` with the named metadata stream's declared size in
/// the stream directory inflated to `size`, overrunning the section's physical
/// data into its zero-filled virtual tail — the oversized-stream / "virtual
/// segment" obfuscator trick. The stream's data bytes are untouched; only the
/// directory's size field is enlarged. Panics if the stream is absent.
pub fn inflate_stream_size(image: &[u8], name: &str, size: u32) -> Vec<u8> {
    let mut out = image.to_vec();
    let root = out
        .windows(4)
        .position(|w| w == b"BSJB")
        .expect("metadata root signature");
    let u32_at = |b: &[u8], o: usize| u32::from_le_bytes(b[o..o + 4].try_into().unwrap());
    let u16_at = |b: &[u8], o: usize| u16::from_le_bytes(b[o..o + 2].try_into().unwrap());

    let version_len = u32_at(&out, root + 12) as usize;
    let mut o = root + 16 + version_len + 2;
    let count = u16_at(&out, o);
    o += 2;

    for _ in 0..count {
        let size_field = o + 4; // after the 4-byte offset
        o += 8; // offset + size
        let name_start = o;
        while out[o] != 0 {
            o += 1;
        }
        if &out[name_start..o] == name.as_bytes() {
            out[size_field..size_field + 4].copy_from_slice(&size.to_le_bytes());
            return out;
        }
        o += 1;
        while !(o - name_start).is_multiple_of(4) {
            o += 1;
        }
    }
    panic!("stream {name} not found in image");
}

/// Returns a copy of `image` with the CLI header's data directory (#14) zeroed,
/// so the normal lookup finds no .NET header — the effect of the header-
/// shrinking trick that lowers `NumberOfRvaAndSizes` below 15, but done without
/// resizing the array so the PE still parses. The metadata itself is untouched,
/// so a signature scan can still recover it.
pub fn hide_clr_directory(image: &[u8]) -> Vec<u8> {
    let mut out = image.to_vec();
    let u16_at = |b: &[u8], o: usize| u16::from_le_bytes(b[o..o + 2].try_into().unwrap());
    let u32_at = |b: &[u8], o: usize| u32::from_le_bytes(b[o..o + 4].try_into().unwrap());

    let pe_header = u32_at(&out, 0x3C) as usize; // e_lfanew
    let optional_header = pe_header + 4 + 20; // PE signature + COFF header
    let magic = u16_at(&out, optional_header);
    // Data directories follow the fixed optional-header fields: 96 bytes for
    // PE32 (magic 0x10b), 112 for PE32+ (0x20b).
    let directories = optional_header + if magic == 0x20b { 112 } else { 96 };
    let clr_directory = directories + 14 * 8; // directory #14, 8 bytes each
    out[clr_directory..clr_directory + 8].fill(0);
    out
}

/// The metadata-root stream names, in order, parsed out of a PE image by its
/// `BSJB` signature. Lets a test confirm a duplicate/extra stream is present.
pub fn stream_names(image: &[u8]) -> Vec<String> {
    let root = image
        .windows(4)
        .position(|w| w == b"BSJB")
        .expect("metadata root signature");
    let md = &image[root..];
    let u32_at = |o: usize| u32::from_le_bytes(md[o..o + 4].try_into().unwrap());
    let u16_at = |o: usize| u16::from_le_bytes(md[o..o + 2].try_into().unwrap());

    let version_len = u32_at(12) as usize;
    let mut o = 16 + version_len + 2; // version string, then the flags field
    let count = u16_at(o);
    o += 2;

    let mut names = Vec::new();
    for _ in 0..count {
        o += 8; // offset + size
        let name_start = o;
        while md[o] != 0 {
            o += 1;
        }
        names.push(String::from_utf8_lossy(&md[name_start..o]).into_owned());
        o += 1;
        while !(o - name_start).is_multiple_of(4) {
            o += 1;
        }
    }
    names
}
