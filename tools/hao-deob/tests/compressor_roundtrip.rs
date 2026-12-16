//! hao-obf's whole-assembly compressor vs hao-deob's unpacker, best-effort.
//!
//! The packer stores its LCG key as a value-preserving arithmetic chain, not a
//! plaintext `ldc.i4`, so hao-deob's static key recovery cannot read it and the
//! unpacker cannot statically restore the inner module — by design, under the
//! obf/deob independence principle. The obf is never shaped to be unpackable.
//! What this asserts:
//!
//! 1. The packer really encrypts the payload (the stored resource is not a
//!    standalone DEFLATE stream).
//! 2. hao-deob stays sound on a stub it cannot unpack: `deobfuscate` succeeds and
//!    the result still runs correctly (the loader reconstructs its key, decrypts,
//!    inflates and invokes the inner entry point at run time).
//!
//! That the packed stub runs at all is the compressor's execution-correctness
//! proof; hao-obf's own `compressor` test packs the real `Sample` and runs it.

use std::process::Command;

use hao::prelude::well_known::SystemType;
use hao::prelude::*;
use hao_obf::protections::compressor::Compressor;
use hao_obf::Obfuscator;

/// A console program whose `Main(string[])` prints a fixed line and then one
/// line per argument.
fn echo_module() -> Module {
    let mut module = Module::new("Echo", ModuleKind::Console, TargetRuntime::NetCore(9));
    module.add_assembly_ref((
        WellKnownModule::SystemConsole,
        Version {
            major: 9,
            ..Default::default()
        },
    ));
    let object = module.corlib_type(SystemType::Object).unwrap();
    let console = module
        .import_type_from("System.Console", SystemType::Console)
        .unwrap();
    let write_line = module
        .import_method_on(
            &console,
            "WriteLine",
            MethodSig::new_static(TypeSig::VOID, vec![TypeSig::STRING]),
        )
        .unwrap();

    let program = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
        "",
        "Program",
        Some(object),
    ));
    let string_array = TypeSig::sz_array(TypeSig::STRING);
    let main = program.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            "Main",
            MethodSig::new_static(TypeSig::VOID, vec![string_array]),
        )
        .with_body(Emitter::build(move |e| {
            e.ldstr("packed program");
            e.emit(Instruction::call(write_line.clone()));
            let i = e.declare_local(TypeSig::INT32);
            let top = e.label();
            let done = e.label();
            e.ldc_i4(0).stloc(i);
            e.mark(top);
            e.ldloc(i)
                .ldarg(0)
                .op(OpCode::Ldlen)
                .op(OpCode::Conv_I4)
                .branch(OpCode::Bge, done);
            e.ldarg(0).ldloc(i).ldelem_ref();
            e.emit(Instruction::call(write_line.clone()));
            e.ldloc(i).ldc_i4(1).op(OpCode::Add).stloc(i);
            e.branch(OpCode::Br, top);
            e.mark(done);
            e.ret();
        })),
    );
    module.entry_point = Some(main);
    module
}

fn packed_echo() -> Module {
    let mut module = echo_module();
    Obfuscator::new()
        .add_protection(Compressor::new())
        .obfuscate(&mut module)
        .unwrap();
    module
}

#[test]
fn packed_payload_is_encrypted() {
    use std::io::Read;

    // The packer encrypts the payload: raw-inflating the stored resource directly
    // must fail (or yield garbage), proving it is not a standalone DEFLATE stream.
    let packed = packed_echo();
    assert!(
        packed.find_type(("", "Loader")).is_some(),
        "the packer should produce a loader stub"
    );
    let resource = packed
        .embedded_resource("payload")
        .expect("the packed image is embedded as the \"payload\" resource");
    let mut decoder = flate2::read::DeflateDecoder::new(&resource[..]);
    let mut out = Vec::new();
    match decoder.read_to_end(&mut out) {
        Err(_) => {} // corrupt stream — expected: the bytes are encrypted
        Ok(_) => assert!(
            Module::from_bytes(&out).is_err(),
            "the encrypted payload must not inflate directly to a valid module"
        ),
    }
}

#[test]
fn deob_stays_sound_and_the_stub_still_runs() {
    // hao-deob cannot statically recover the obscured key, so best-effort: it must
    // not corrupt the stub. `deobfuscate` succeeds and the result still writes.
    let packed = packed_echo();
    let recovered = hao_deob::deobfuscate(packed).unwrap();
    let data = recovered.write().expect("the deob output still writes");

    // And it still runs correctly: the loader reconstructs its key at run time,
    // decrypts, inflates, loads the inner module and invokes it with the args.
    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("compressor_sound_run");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("Echo.dll"), &data).unwrap();
    std::fs::write(
        dir.join("Echo.runtimeconfig.json"),
        r#"{"runtimeOptions":{"tfm":"net9.0","framework":{"name":"Microsoft.NETCore.App","version":"9.0.0"}}}"#,
    )
    .unwrap();

    let Ok(output) = Command::new("dotnet")
        .arg(dir.join("Echo.dll"))
        .arg("alpha")
        .arg("beta")
        .output()
    else {
        eprintln!("skipping run: dotnet not installed");
        return;
    };
    assert!(
        output.status.success(),
        "deob output failed to run: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "packed program\nalpha\nbeta\n",
        "the deobfuscated stub still runs correctly with its args"
    );
}
