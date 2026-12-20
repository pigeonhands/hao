//! Method-body encryption: an eligible method's IL is encrypted at rest and
//! rebuilt at load, yet the program prints the same result under `dotnet`.
#![cfg(feature = "body_encryption")]

use std::process::Command;

use hao::dotnet::il::OpCode;
use hao::prelude::well_known::SystemType;
use hao::prelude::*;
use hao_obf::protections::body_encryption::BodyEncryption;
use hao_obf::{Obfuscator, Scope};

/// A distinctive 32-bit constant baked into `Secret`'s IL (emitted as a full
/// `ldc.i4`, so its little-endian bytes appear verbatim in the plaintext body).
const MARKER: i32 = 0x51C2_E7A3u32 as i32;

/// A console app whose `Secret(int) -> int` exercises a local, a branch and the
/// [`MARKER`] constant; `Main` prints `Secret(3)` then `Secret(50)`.
///
/// `Secret(a)`: `c = a * 3; if (c > 100) c = c + MARKER; return c;`
///   - 3  → c=9   → !>100 → 9
///   - 50 → c=150 → >100  → 150 + MARKER
fn secret_module() -> Module {
    let mut module = Module::new("Enc", ModuleKind::Console, TargetRuntime::NetCore(9));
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
    let write_line_int = module
        .import_method_on(
            &console,
            "WriteLine",
            MethodSig::new_static(TypeSig::VOID, vec![TypeSig::INT32]),
        )
        .unwrap();

    let program = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
        "",
        "Program",
        Some(object),
    ));

    let secret = program.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            "Secret",
            MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]),
        )
        .with_body(Emitter::build(|e| {
            let c = e.declare_local(TypeSig::INT32);
            let skip = e.label();
            e.ldarg(0).ldc_i4(3).op(OpCode::Mul).stloc(c); // c = a * 3
            e.ldloc(c).ldc_i4(100).op(OpCode::Cgt); // c > 100 ?
            e.branch(OpCode::Brfalse, skip);
            e.ldloc(c).ldc_i4(MARKER).op(OpCode::Add).stloc(c); // c = c + MARKER
            e.mark(skip);
            e.ldloc(c).ret(); // return c
        })),
    );

    let main = program.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            "Main",
            MethodSig::new_static(TypeSig::VOID, vec![]),
        )
        .with_body(Emitter::build(|e| {
            e.ldc_i4(3)
                .emit(Instruction::call(secret.clone()))
                .emit(Instruction::call(write_line_int.clone()));
            e.ldc_i4(50)
                .emit(Instruction::call(secret.clone()))
                .emit(Instruction::call(write_line_int.clone()));
            e.ret();
        })),
    );
    module.entry_point = Some(main);
    module
}

fn run_named(module: &Module, asm: &str, name: &str) -> Option<String> {
    let data = module.write().expect("write");
    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(format!("{asm}.dll")), &data).unwrap();
    std::fs::write(
        dir.join(format!("{asm}.runtimeconfig.json")),
        r#"{"runtimeOptions":{"tfm":"net9.0","framework":{"name":"Microsoft.NETCore.App","version":"9.0.0"}}}"#,
    )
    .unwrap();
    let out = Command::new("dotnet")
        .arg(dir.join(format!("{asm}.dll")))
        .output()
        .ok()?;
    assert!(
        out.status.success(),
        "exe failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// `Secret` keeps its name/signature but its body becomes a reflection stub, and
/// its arithmetic (and the marker constant) leaves the method body.
#[test]
fn encrypts_only_the_scoped_method() {
    let mut module = secret_module();
    Obfuscator::new()
        .add_protection_for(BodyEncryption::new(), Scope::named("Secret"))
        .obfuscate(&mut module)
        .unwrap();

    assert!(
        module
            .all_types()
            .iter()
            .any(|t| t.get().name == "HaoBodies"),
        "the HaoBodies loader was injected"
    );
    let secret = module
        .all_methods()
        .into_iter()
        .find(|m| m.get().name == "Secret")
        .unwrap();
    let body = secret.get().body.clone().unwrap();
    assert!(
        body.instructions
            .iter()
            .any(|i| matches!(&i.operand, Operand::Token(t) if t.name() == "Invoke")),
        "Secret's body is now a reflection stub"
    );
    assert!(
        !body.instructions.iter().any(|i| i.opcode == OpCode::Mul),
        "Secret's original arithmetic is gone from its body"
    );
    assert!(
        !body
            .instructions
            .iter()
            .any(|i| matches!(i.operand, Operand::Int32(MARKER))),
        "the marker constant left Secret's body"
    );
}

/// The shipped image does not contain the plaintext IL marker, yet the program
/// still prints what the unobfuscated reference prints.
#[test]
fn body_encrypted_at_rest_and_runs_identically_under_dotnet() {
    let reference = secret_module();
    let mut module = secret_module();
    Obfuscator::new()
        .add_protection_for(BodyEncryption::new(), Scope::named("Secret"))
        .obfuscate(&mut module)
        .unwrap();

    // Encrypted at rest: the marker's little-endian bytes are in the reference
    // image's method IL but absent from the obfuscated image (only ciphertext).
    let marker = MARKER.to_le_bytes();
    let reference_bytes = reference.write().unwrap();
    let obfuscated_bytes = module.write().unwrap();
    assert!(
        contains(&reference_bytes, &marker),
        "the reference image carries the plaintext marker IL"
    );
    assert!(
        !contains(&obfuscated_bytes, &marker),
        "the obfuscated image has no plaintext marker IL (encrypted at rest)"
    );

    let expected = run_named(&reference, "Enc", "enc_reference");
    match (run_named(&module, "Enc", "enc_body"), expected) {
        (Some(got), Some(want)) => {
            assert_eq!(got, want, "body-encrypted output matches the reference");
            let expected_second = 150i32.wrapping_add(MARKER);
            assert_eq!(got, format!("9\n{expected_second}\n"));
        }
        _ => eprintln!("skipping run: dotnet not installed"),
    }
}

/// Whether `haystack` contains `needle` as a contiguous subslice.
fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

/// On a .NET Framework / Mono target the loader's DynamicILInfo facade does not
/// exist, so the protection must leave the module completely untouched.
#[test]
fn net_framework_target_is_left_untouched() {
    let mut module = Module::new("Fw", ModuleKind::Dll, TargetRuntime::NetFramework);
    let object = module.corlib_type(SystemType::Object).unwrap();
    let program = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
        "",
        "C",
        Some(object),
    ));
    // static int Triple(int x) => x * 3;  (eligible: token-free int(int))
    program.add_method(
        Method::public_static(
            "Triple",
            MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]),
        )
        .with_body(Emitter::build(|e| {
            e.ldarg(0).ldc_i4(3).op(OpCode::Mul).ret();
        })),
    );

    Obfuscator::new()
        .add_protection(BodyEncryption::new())
        .obfuscate(&mut module)
        .unwrap();

    assert!(
        !module
            .all_types()
            .iter()
            .any(|t| t.get().name == "HaoBodies"),
        "no loader injected on a .NET Framework target"
    );
    let triple = module
        .all_methods()
        .into_iter()
        .find(|m| m.get().name == "Triple")
        .unwrap();
    assert!(
        triple
            .get()
            .body
            .as_ref()
            .unwrap()
            .instructions
            .iter()
            .any(|i| i.opcode == OpCode::Mul),
        "Triple keeps its original body on a .NET Framework target"
    );
}
