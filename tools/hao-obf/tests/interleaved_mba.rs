//! Interleaved MBA: a method with several arithmetic sites gets its expressions
//! MBA-expanded and interleaved, yet the program prints the same under `dotnet`.

use std::process::Command;

use hao::dotnet::il::OpCode;
use hao::prelude::well_known::SystemType;
use hao::prelude::*;
use hao_obf::protections::interleaved_mba::InterleavedMba;
use hao_obf::{Obfuscator, Scope};

/// A console app whose `F(a,b,c,d)` reduces four independent arithmetic sites —
/// `(a+b) + (c^d) + (a&d) + (b|c)` — so there is real cross-site interleaving to
/// do. `Main` prints `F(7,9,3,5)` then `F(-1,2,-3,4)`.
fn four_site_module() -> Module {
    let mut module = Module::new("IMba", ModuleKind::Console, TargetRuntime::NetCore(9));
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

    let f = program.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            "F",
            MethodSig::new_static(
                TypeSig::INT32,
                vec![
                    TypeSig::INT32,
                    TypeSig::INT32,
                    TypeSig::INT32,
                    TypeSig::INT32,
                ],
            ),
        )
        .with_body(Emitter::build(|e| {
            e.ldarg(0).ldarg(1).op(OpCode::Add); // a + b
            e.ldarg(2).ldarg(3).op(OpCode::Xor); // c ^ d
            e.op(OpCode::Add);
            e.ldarg(0).ldarg(3).op(OpCode::And); // a & d
            e.op(OpCode::Add);
            e.ldarg(1).ldarg(2).op(OpCode::Or); // b | c
            e.op(OpCode::Add);
            e.ret();
        })),
    );

    let main = program.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            "Main",
            MethodSig::new_static(TypeSig::VOID, vec![]),
        )
        .with_body(Emitter::build(|e| {
            e.ldc_i4(7)
                .ldc_i4(9)
                .ldc_i4(3)
                .ldc_i4(5)
                .emit(Instruction::call(f.clone()))
                .emit(Instruction::call(write_line_int.clone()));
            e.ldc_i4(-1)
                .ldc_i4(2)
                .ldc_i4(-3)
                .ldc_i4(4)
                .emit(Instruction::call(f.clone()))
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

/// The transform must add temp locals and introduce MBA (bitwise) ops into `F`.
fn f_was_transformed(module: &Module) -> bool {
    let f = module
        .all_methods()
        .into_iter()
        .find(|m| m.get().name == "F")
        .unwrap();
    let body = f.get().body.clone().unwrap();
    body.locals.len() >= 2
        && body.instructions.iter().any(|i| {
            matches!(
                i.opcode,
                OpCode::And | OpCode::Or | OpCode::Xor | OpCode::Not
            )
        })
}

#[test]
fn interleaved_method_runs_the_same_under_dotnet() {
    let reference = four_site_module();
    let expected = run_named(&reference, "IMba", "imba_reference");

    // Several seeds exercise distinct interleavings; each must behave identically.
    for seed in [1u64, 42, 9999] {
        let mut module = four_site_module();
        Obfuscator::new()
            .with_seed(seed)
            .add_protection_for(InterleavedMba::new(), Scope::named("F"))
            .obfuscate(&mut module)
            .unwrap();
        assert!(f_was_transformed(&module), "F interleaved at seed {seed}");

        match (run_named(&module, "IMba", "imba_obf"), expected.clone()) {
            (Some(got), Some(want)) => {
                assert_eq!(got, want, "seed {seed}");
                assert_eq!(got, "38\n-3\n", "seed {seed}");
            }
            _ => eprintln!("skipping run: dotnet not installed"),
        }
    }
}
