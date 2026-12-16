//! Strong-name signing / delay-signing of obfuscator output (the `signing`
//! feature), exercised through the compressor stub.
#![cfg(all(feature = "signing", feature = "compressor"))]

use hao::dotnet::SnkKey;
use hao::prelude::well_known::SystemType;
use hao::prelude::*;
use hao_obf::protections::compressor::Compressor;
use hao_obf::Obfuscator;
use pewter::pe::definition::PEImageDef;
use pewter::pe::sections::cor20::{Cor20Flags, ImageCor20Header};

/// Generates a 1024-bit SNK with Mono's `sn` and extracts its public key,
/// returning `(full_snk, public_key_blob)`; `None` if `sn` is unavailable.
fn sn_keys() -> Option<(Vec<u8>, Vec<u8>)> {
    // Unique per call (not just per process): both signing tests live in one
    // test binary and run in parallel, so a process-id-keyed dir would race on
    // the shared `key.snk`.
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("hao-obf-snk-{}-{seq}", std::process::id()));
    std::fs::create_dir_all(&dir).ok()?;
    let full = dir.join("key.snk");
    let public = dir.join("key.pub");
    let run = |args: &[&std::ffi::OsStr]| {
        std::process::Command::new("sn")
            .args(args)
            .status()
            .ok()
            .filter(|s| s.success())
    };
    use std::ffi::OsStr;
    run(&[
        OsStr::new("-q"),
        OsStr::new("-k"),
        OsStr::new("1024"),
        full.as_os_str(),
    ])?;
    run(&[
        OsStr::new("-q"),
        OsStr::new("-p"),
        full.as_os_str(),
        public.as_os_str(),
    ])?;
    Some((std::fs::read(&full).ok()?, std::fs::read(&public).ok()?))
}

/// A minimal console program that can be packed.
fn console_exe() -> Module {
    let mut module = Module::new("Signed", ModuleKind::Console, TargetRuntime::NetCore(9));
    let object = module.corlib_type(SystemType::Object).unwrap();
    let program = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
        "",
        "Program",
        Some(object),
    ));
    let main = program.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            "Main",
            MethodSig::new_static(TypeSig::VOID, vec![TypeSig::sz_array(TypeSig::STRING)]),
        )
        .with_body(Emitter::build(|e| {
            e.ret();
        })),
    );
    module.entry_point = Some(main);
    module
}

/// Stamps `module`'s assembly with a strong-name public key.
fn set_public_key(module: &Module, public_key: &[u8]) {
    let assembly = module.assembly.as_ref().unwrap();
    let mut assembly = assembly.get_mut();
    assembly.flags = AssemblyFlags::PublicKey;
    assembly.public_key = public_key.to_vec();
}

/// Parses the COR20 header out of a written PE image.
fn cor20(bytes: &[u8]) -> ImageCor20Header {
    let image = PEImageDef::parse(bytes).expect("parse PE");
    let rva = image
        .optional_header
        .data_directories
        .clr_runtime_header
        .virtual_address;
    let data = image.data_at_rva(rva).expect("COR20 data");
    ImageCor20Header::parse_bytes(data).expect("parse COR20")
}

#[test]
fn stub_is_delay_signed_from_the_inherited_public_key() {
    let Some((_full, public)) = sn_keys() else {
        eprintln!("skipping: `sn` is not available");
        return;
    };

    // A strong-named input, packed, with no user-supplied SNK: the stub
    // inherits the public key and the write path delay-signs it.
    let mut module = console_exe();
    set_public_key(&module, &public);

    let obf = Obfuscator::new().add_protection(Compressor::new());
    obf.obfuscate(&mut module).unwrap();
    let bytes = obf.write(&module).expect("write (delay-signed)");

    let header = cor20(&bytes);
    assert!(
        header.flags.contains(Cor20Flags::STRONG_NAME_SIGNED),
        "the delay-signed stub sets STRONG_NAME_SIGNED"
    );
    assert_eq!(
        header.strong_name_signature.size, 128,
        "a signature slot sized to the 1024-bit modulus is reserved"
    );

    let reloaded = Module::from_bytes(&bytes).expect("reload");
    assert_eq!(
        reloaded.assembly.as_ref().unwrap().get().public_key,
        public,
        "the stub carries the strong-name public key"
    );

    // Delay-signed: the reserved slot is left zero (a later `sn -R` fills it).
    let image = PEImageDef::parse(&bytes).unwrap();
    let slot = image
        .data_at_rva(header.strong_name_signature.virtual_address)
        .unwrap();
    assert!(
        slot[..128].iter().all(|&b| b == 0),
        "the delay-signed slot is left zero"
    );
}

#[test]
fn stub_is_fully_signed_with_a_supplied_snk() {
    let Some((full, public)) = sn_keys() else {
        eprintln!("skipping: `sn` is not available");
        return;
    };

    // A full SNK supplied via config signs the stub for real.
    let mut module = console_exe();
    set_public_key(&module, &public);

    let key = SnkKey::from_snk(&full).expect("parse SNK");
    let obf = Obfuscator::new()
        .add_protection(Compressor::new())
        .with_signing_key(key);
    obf.obfuscate(&mut module).unwrap();
    let bytes = obf.write(&module).expect("write (signed)");

    let header = cor20(&bytes);
    assert!(
        header.flags.contains(Cor20Flags::STRONG_NAME_SIGNED),
        "the signed stub sets STRONG_NAME_SIGNED"
    );

    let image = PEImageDef::parse(&bytes).unwrap();
    let slot = image
        .data_at_rva(header.strong_name_signature.virtual_address)
        .unwrap();
    assert!(
        slot[..128].iter().any(|&b| b != 0),
        "a real signature was written into the slot"
    );
}
