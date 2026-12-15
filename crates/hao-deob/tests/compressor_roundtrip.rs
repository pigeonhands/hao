//! Round-trips hao-obf's whole-assembly compressor through hao-deob's unpacker:
//! pack a small console assembly into a loader stub, then deobfuscate and confirm
//! the inner module is recovered (original type back, loader and payload gone,
//! entry point restored) — and, when `dotnet` is present, that the recovered
//! image still runs with the original output.

use std::process::Command;

use hao::prelude::well_known::SystemType;
use hao::prelude::*;
use hao_obf::protections::compressor::Compressor;
use hao_obf::Obfuscator;

/// A console program whose `Main(string[])` prints a fixed line and then one
/// line per argument — identical in behaviour to hao-obf's own compressor test
/// fixture, so the packed-then-unpacked image can be run and compared.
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
fn packed_payload_is_encrypted_then_unpacks() {
    use std::io::Read;

    // The packer now encrypts the payload: raw-inflating the stored resource
    // directly must fail (or yield garbage), proving it is not a standalone
    // DEFLATE stream...
    let packed = packed_echo();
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

    // ...yet the unpacker recovers the key from the loader, decrypts and inflates,
    // restoring the inner module.
    let recovered = hao_deob::deobfuscate(packed).unwrap();
    assert!(
        recovered.find_type(("", "Program")).is_some(),
        "the original Program type must be recovered from the encrypted payload"
    );
    assert!(recovered.find_type(("", "Loader")).is_none());
    assert!(recovered.embedded_resource("payload").is_none());
}

#[test]
fn unpacks_the_loader_stub_back_to_the_inner_module() {
    let packed = packed_echo();
    // Sanity: the packer really did replace the program with a loader stub.
    assert!(
        packed.find_type(("", "Loader")).is_some(),
        "fixture should be a loader stub"
    );
    assert!(packed.find_type(("", "Program")).is_none());
    assert!(packed.embedded_resource("payload").is_some());

    // Deobfuscate: HaoObf recognizes the loader stub and the unpacker restores
    // the inner module.
    let recovered = hao_deob::deobfuscate(packed).unwrap();

    assert!(
        recovered.find_type(("", "Program")).is_some(),
        "the original Program type must be recovered"
    );
    assert!(
        recovered.find_type(("", "Loader")).is_none(),
        "the loader stub must be gone"
    );
    assert!(
        recovered.embedded_resource("payload").is_none(),
        "the packed payload resource must be gone"
    );
    let entry = recovered
        .entry_point
        .as_ref()
        .expect("the inner entry point is restored");
    assert_eq!(entry.get().name, "Main");
    let program = recovered.find_type(("", "Program")).unwrap();
    assert!(
        program.get().methods.iter().any(|m| m.ptr_eq(entry)),
        "the entry point is the recovered Program's Main"
    );
}

#[test]
fn recovered_image_still_runs_with_args() {
    let packed = packed_echo();
    let recovered = hao_deob::deobfuscate(packed).unwrap();
    let data = recovered.write().expect("write recovered module");

    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("compressor_unpack_run");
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
        "recovered exe failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "packed program\nalpha\nbeta\n",
        "the recovered program runs directly (no loader) with its args"
    );
}
