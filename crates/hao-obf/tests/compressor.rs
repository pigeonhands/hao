//! The compressor packs the whole assembly into a compressed resource inside a
//! loader stub, and the stub still runs the original program (with args) under
//! `dotnet`.
#![cfg(feature = "compressor")]

use std::process::Command;

use hao::prelude::well_known::SystemType;
use hao::prelude::*;
use hao_obf::protections::compressor::Compressor;
use hao_obf::Obfuscator;

/// A console program whose `Main(string[])` prints a fixed line and then one
/// line per argument: `arg: <value>`.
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
            // Console.WriteLine("packed program");
            e.ldstr("packed program");
            e.emit(Instruction::call(write_line.clone()));

            // for (int i = 0; i < args.Length; i++) Console.WriteLine(args[i]);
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

#[test]
fn packs_away_the_original_program() {
    let mut module = echo_module();
    Obfuscator::new()
        .add_protection(Compressor::new())
        .obfuscate(&mut module)
        .unwrap();

    // The original program type is gone; only the loader stub remains.
    assert!(
        module.all_types().iter().all(|t| t.get().name != "Program"),
        "the original Program type must not survive in the packed stub"
    );
    assert!(
        module.find_type(("", "Loader")).is_some(),
        "a Loader stub type is generated"
    );
    assert!(
        module.embedded_resource("payload").is_some(),
        "the packed image is embedded as the \"payload\" resource"
    );
    let entry = module.entry_point.clone().expect("stub has an entry point");
    assert_eq!(entry.get().name, "Main");
    let loader = module.find_type(("", "Loader")).unwrap();
    assert!(
        loader.get().methods.iter().any(|m| m.ptr_eq(&entry)),
        "the entry point is the Loader's Main"
    );
}

#[test]
fn payload_resource_is_encrypted() {
    use std::io::Read;

    let mut module = echo_module();
    Obfuscator::new()
        .add_protection(Compressor::new())
        .obfuscate(&mut module)
        .unwrap();

    let resource = module
        .embedded_resource("payload")
        .expect("the packed image is embedded as the \"payload\" resource");

    // The payload is `encrypt(deflate(module))`: XOR'd with a per-build LCG
    // keystream, so the stored bytes are no longer a valid raw-DEFLATE stream.
    // Inflating the resource directly must therefore fail, or (if the corrupt
    // stream happens to inflate) yield garbage that is not a loadable module —
    // either way it is not the original payload.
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
fn packed_executable_still_runs_with_args() {
    let mut module = echo_module();
    Obfuscator::new()
        .add_protection(Compressor::new())
        .obfuscate(&mut module)
        .unwrap();
    let data = module.write().expect("write");

    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("compressor_run");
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
        "packed exe failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "packed program\nalpha\nbeta\n",
        "the original program ran (through the loader stub) with its args"
    );
}

/// A console program whose `int Main(string[])` returns a fixed exit code, to
/// check the stub propagates the inner entry point's return value.
fn exit_code_module(code: i32) -> Module {
    let mut module = Module::new("Exit", ModuleKind::Console, TargetRuntime::NetCore(9));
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
            MethodSig::new_static(TypeSig::INT32, vec![TypeSig::sz_array(TypeSig::STRING)]),
        )
        .with_body(Emitter::build(move |e| {
            e.ldc_i4(code).ret();
        })),
    );
    module.entry_point = Some(main);
    module
}

#[test]
fn packed_executable_propagates_the_exit_code() {
    let mut module = exit_code_module(7);
    Obfuscator::new()
        .add_protection(Compressor::new())
        .obfuscate(&mut module)
        .unwrap();
    let data = module.write().expect("write");

    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("compressor_exit");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("Exit.dll"), &data).unwrap();
    std::fs::write(
        dir.join("Exit.runtimeconfig.json"),
        r#"{"runtimeOptions":{"tfm":"net9.0","framework":{"name":"Microsoft.NETCore.App","version":"9.0.0"}}}"#,
    )
    .unwrap();

    let Ok(status) = Command::new("dotnet").arg(dir.join("Exit.dll")).status() else {
        eprintln!("skipping run: dotnet not installed");
        return;
    };
    assert_eq!(
        status.code(),
        Some(7),
        "the stub returned the inner entry point's exit code"
    );
}

/// A minimal console/GUI program: a `Program.Main(string[])` that just returns,
/// so it can be packed and written for any target runtime without external
/// dependencies beyond the core library.
fn minimal_exe(kind: ModuleKind, runtime: TargetRuntime) -> Module {
    let mut module = Module::new("App", kind, runtime);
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

/// Reads the PE optional-header `Subsystem` field (2 = Windows GUI, 3 = console)
/// straight out of written image bytes, since a reloaded [`Module`] does not
/// recover its kind from the subsystem.
fn pe_subsystem(bytes: &[u8]) -> u16 {
    let e_lfanew = u32::from_le_bytes(bytes[0x3C..0x40].try_into().unwrap()) as usize;
    // PE signature (4) + COFF header (20) + offset of Subsystem in the PE32
    // optional header (68).
    let off = e_lfanew + 4 + 20 + 68;
    u16::from_le_bytes(bytes[off..off + 2].try_into().unwrap())
}

#[test]
fn winexe_stays_windows_after_packing() {
    // A GUI app (WinExe) must not repack as a console app (console-window flash).
    let mut module = minimal_exe(ModuleKind::Windows, TargetRuntime::NetCore(9));
    Obfuscator::new()
        .add_protection(Compressor::new())
        .obfuscate(&mut module)
        .unwrap();
    assert_eq!(
        module.kind(),
        ModuleKind::Windows,
        "the stub keeps the original image kind"
    );
    let bytes = module.write().expect("write stub");
    assert_eq!(
        pe_subsystem(&bytes),
        2,
        "the written stub is a Windows GUI subsystem image"
    );
}

#[test]
fn preserves_assembly_version_culture_and_public_key() {
    let mut module = minimal_exe(ModuleKind::Console, TargetRuntime::NetCore(9));
    let public_key = vec![0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88];
    {
        let assembly = module.assembly.as_ref().unwrap();
        let mut assembly = assembly.get_mut();
        assembly.version = Version {
            major: 4,
            minor: 2,
            build: 1,
            revision: 0,
        };
        assembly.culture = "en-GB".into();
        assembly.flags = AssemblyFlags::PublicKey;
        assembly.public_key = public_key.clone();
    }

    Obfuscator::new()
        .add_protection(Compressor::new())
        .obfuscate(&mut module)
        .unwrap();
    let bytes = module.write().expect("write stub");
    let reloaded = Module::from_bytes(&bytes).expect("reload");

    let assembly = reloaded.assembly.as_ref().expect("stub assembly").clone();
    let assembly = assembly.get();
    assert_eq!(
        (
            assembly.version.major,
            assembly.version.minor,
            assembly.version.build
        ),
        (4, 2, 1),
        "the original assembly version is carried onto the stub"
    );
    assert_eq!(assembly.culture, "en-GB", "the culture is preserved");
    assert_eq!(
        assembly.public_key, public_key,
        "the strong-name public key is carried onto the stub"
    );
    assert!(
        assembly.flags.contains(AssemblyFlags::PublicKey),
        "the assembly flags are preserved"
    );
}

#[test]
fn framework_module_uses_system_ecma_refs() {
    // A .NET Framework target must pull DeflateStream/CompressionMode from
    // System.dll (ECMA token), not the Core System.IO.Compression facade.
    let mut module = minimal_exe(ModuleKind::Console, TargetRuntime::NetFramework);
    Obfuscator::new()
        .add_protection(Compressor::new())
        .obfuscate(&mut module)
        .unwrap();
    let bytes = module.write().expect("write framework stub");
    let reloaded = Module::from_bytes(&bytes).expect("reload");

    const ECMA: [u8; 8] = [0xb7, 0x7a, 0x5c, 0x56, 0x19, 0x34, 0xe0, 0x89];
    let system = reloaded
        .find_assembly_ref("System")
        .expect("a reference to System.dll");
    assert_eq!(system.get().public_key_or_token, ECMA.to_vec());
    assert_eq!(system.get().version.major, 4);
    assert!(
        reloaded
            .find_assembly_ref("System.IO.Compression")
            .is_none(),
        "the Core compression facade must not be referenced on Framework"
    );
    // The DeflateStream type reference resolves through System.dll.
    let deflate = reloaded
        .type_refs
        .iter()
        .find(|t| t.get().name == "DeflateStream")
        .expect("a DeflateStream type reference")
        .clone();
    let deflate = deflate.get();
    assert_eq!(deflate.full_name(), "System.IO.Compression.DeflateStream");
    let scope_asm = match deflate.scope.as_ref().expect("a resolution scope") {
        ResolutionScope::AssemblyRef(a) => a.get().name.clone(),
        other => panic!("DeflateStream should resolve through an assembly ref, got {other:?}"),
    };
    assert_eq!(scope_asm, "System");
}

#[test]
fn carries_assembly_and_module_custom_attributes() {
    // An inner module carrying an assembly-level attribute (with an argument)
    // and a module-level attribute must have both deep-imported onto the stub,
    // surviving a reload — not left only inside the packed blob.
    let mut module = minimal_exe(ModuleKind::Console, TargetRuntime::NetCore(9));

    // [assembly: TargetFrameworkAttribute(".NETCoreApp,Version=v9.0")]
    let tfa = module
        .corlib_type(("System.Runtime.Versioning", "TargetFrameworkAttribute"))
        .unwrap();
    let tfa_ctor: CustomAttributeCtor = module
        .import_method_on(
            &tfa,
            ".ctor",
            MethodSig::new_instance(TypeSig::VOID, vec![TypeSig::STRING]),
        )
        .unwrap()
        .try_into()
        .unwrap();
    let tfa_value = CustomAttributeValue {
        fixed: vec![".NETCoreApp,Version=v9.0".into()],
        named: vec![],
    };
    let tfa_attr = CustomAttribute::new(tfa_ctor, &tfa_value).unwrap();
    let tfa_blob = tfa_attr.value.clone();
    module
        .assembly
        .as_ref()
        .unwrap()
        .get_mut()
        .custom_attributes
        .push(tfa_attr);

    // [module: CompilerGeneratedAttribute]
    let cg_ctor = module
        .corlib_attribute((
            "System.Runtime.CompilerServices",
            "CompilerGeneratedAttribute",
        ))
        .unwrap();
    module
        .module
        .get_mut()
        .custom_attributes
        .push(CustomAttribute::without_arguments(cg_ctor));

    Obfuscator::new()
        .add_protection(Compressor::new())
        .obfuscate(&mut module)
        .unwrap();
    let bytes = module.write().expect("write stub");
    let reloaded = Module::from_bytes(&bytes).expect("reload");

    let assembly = reloaded.assembly.as_ref().expect("stub assembly").clone();
    let carried = assembly
        .get()
        .custom_attributes
        .iter()
        .find(|a| a.type_name().ends_with("TargetFrameworkAttribute"))
        .cloned()
        .expect("the assembly-level TargetFrameworkAttribute was carried onto the stub");
    assert_eq!(
        carried.value, tfa_blob,
        "the attribute's encoded argument blob survived verbatim"
    );

    assert!(
        reloaded
            .module
            .get()
            .custom_attributes
            .iter()
            .any(|a| a.type_name().ends_with("CompilerGeneratedAttribute")),
        "the module-level attribute was carried onto the stub"
    );
}

#[test]
fn stub_is_marked_anti_ildasm() {
    // The shipped stub is always anti-ILDasm, even when the compressor runs
    // alone (no anti-ildasm pass): its loader IL would otherwise be trivially
    // disassemblable.
    let mut module = minimal_exe(ModuleKind::Console, TargetRuntime::NetCore(9));
    Obfuscator::new()
        .add_protection(Compressor::new())
        .obfuscate(&mut module)
        .unwrap();
    let bytes = module.write().expect("write stub");
    let reloaded = Module::from_bytes(&bytes).expect("reload");

    let assembly = reloaded.assembly.as_ref().expect("stub assembly").clone();
    let suppress: Vec<_> = assembly
        .get()
        .custom_attributes
        .iter()
        .filter(|a| a.type_name() == "System.Runtime.CompilerServices.SuppressIldasmAttribute")
        .cloned()
        .collect();
    assert_eq!(
        suppress.len(),
        1,
        "the stub assembly carries exactly one SuppressIldasmAttribute"
    );
}

#[cfg(feature = "integrity")]
#[test]
fn integrity_then_compressor_is_rejected() {
    use hao_obf::protections::integrity::Integrity;

    // Packing integrity-protected code would emit a binary that throws at
    // launch (Assembly.Load(byte[]) => empty Location); the compressor must
    // fail loudly instead.
    let mut module = minimal_exe(ModuleKind::Console, TargetRuntime::NetCore(9));
    let result = Obfuscator::new()
        .add_protection(Integrity::new())
        .add_protection(Compressor::new())
        .obfuscate(&mut module);
    let err = result.expect_err("integrity + compressor must be rejected");
    assert!(
        err.to_string().contains("integrity"),
        "the error names the integrity incompatibility: {err}"
    );
}

#[test]
fn library_without_entry_point_is_left_untouched() {
    // No entry point -> nothing to invoke -> the module must be unchanged.
    let mut module = Module::new("Lib", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let object = module.corlib_type(SystemType::Object).unwrap();
    module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "App",
        "Widget",
        Some(object),
    ));

    Obfuscator::new()
        .add_protection(Compressor::new())
        .obfuscate(&mut module)
        .unwrap();

    assert!(
        module.find_type(("App", "Widget")).is_some(),
        "a library is not packed"
    );
    assert!(module.embedded_resource("payload").is_none());
}
