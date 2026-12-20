//! `#US` string literals that aren't valid UTF-16 (an unpaired surrogate, as
//! string-encrypting obfuscators produce) must survive a load and re-write unit
//! for unit, not be replaced with U+FFFD.

use hao::dotnet::il::Operand;
use hao::prelude::well_known::SystemType;
use hao::prelude::*;

/// The `#US` blob of `"AZ"`: length 5, two UTF-16 units, then the flag byte.
const PLACEHOLDER: [u8; 6] = [0x05, b'A', 0x00, b'Z', 0x00, 0x00];

/// A module whose method loads the literal `"A"` followed by a lone high
/// surrogate (U+D800). `Emitter::ldstr` takes a `&str`, which can't hold one,
/// so the module is written with the placeholder `"AZ"` and the `Z` unit is
/// patched to 0xD800 in the image.
fn lone_surrogate_image() -> Vec<u8> {
    let mut module = Module::new("Strings", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let object = module.corlib_type(SystemType::Object).unwrap();
    let ty = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "NS",
        "C",
        Some(object),
    ));
    ty.add_method(
        Method::public_static("M", MethodSig::new_static(TypeSig::VOID, vec![])).with_body(
            hao::dotnet::il::Emitter::build(|e| {
                e.ldstr("AZ").pop().ret();
            }),
        ),
    );
    let mut bytes = module.write().unwrap();
    let at = bytes
        .windows(PLACEHOLDER.len())
        .position(|w| w == PLACEHOLDER)
        .expect("placeholder literal in #US");
    bytes[at + 3..at + 5].copy_from_slice(&0xD800u16.to_le_bytes());
    // The trailing flag marks a literal with units above 0xFF.
    bytes[at + 5] = 1;
    bytes
}

/// The UTF-16 units of the `#US` literal `"A\u{D800}"` as written.
const LONE_SURROGATE: [u8; 6] = [0x05, b'A', 0x00, 0x00, 0xD8, 0x01];

#[test]
fn lone_surrogate_literal_round_trips() {
    let image = lone_surrogate_image();
    assert!(image.windows(6).any(|w| w == LONE_SURROGATE), "fixture");

    let module = Module::from_bytes(&image).unwrap();
    let ty = module
        .all_types()
        .into_iter()
        .find(|t| t.get().name == "C")
        .unwrap();
    let method = ty.get().methods[0].clone();
    let operand = method.get().body.as_ref().unwrap().instructions[0]
        .operand
        .clone();
    assert_eq!(operand, Operand::RawString(vec![u16::from(b'A'), 0xD800]));

    let rewritten = module.write().unwrap();
    assert!(
        rewritten.windows(6).any(|w| w == LONE_SURROGATE),
        "the lone surrogate was not preserved in #US"
    );
}

/// A valid literal still loads as a plain `String`.
#[test]
fn valid_literal_stays_a_string() {
    let mut image = lone_surrogate_image();
    let at = image.windows(6).position(|w| w == LONE_SURROGATE).unwrap();
    image[at..at + 6].copy_from_slice(&PLACEHOLDER);
    let module = Module::from_bytes(&image).unwrap();
    let ty = module
        .all_types()
        .into_iter()
        .find(|t| t.get().name == "C")
        .unwrap();
    let method = ty.get().methods[0].clone();
    let operand = method.get().body.as_ref().unwrap().instructions[0]
        .operand
        .clone();
    assert_eq!(operand, Operand::String("AZ".into()));
}
